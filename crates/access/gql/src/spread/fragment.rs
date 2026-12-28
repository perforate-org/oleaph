//! Part of a query, carried out where the graph is.
//!
//! A [`Fragment`] is a query and some of its rows, each at the step it is
//! to take next. Whoever holds part of the graph takes each row as far as
//! its part leads ([`Going::go`]), and hands back where each came
//! to: a row that wants a vertex held elsewhere goes on there. A path
//! through the graph so costs a round trip for each time it leaves a
//! shard, not for each hop.
//!
//! Only steps that treat each row apart are taken so. A row stops at the
//! first of the others, which wants them all.
//!
//! ```text
//! fragment = asked visible? place count u32 (u16(vgp) placed)*
//! carried  = mark? count u32 ((1 u32(times) | 2 u16(vgp) | 3 | 4) placed)* details
//! placed   = u32(step) owes? row
//! visible? = 0 | 1 visible
//! owes?    = 0 | 1 u64(vertex)
//! mark?    = 0 | 1 u64
//! ```
//!
//! For whoever does not see all of the graph, a part takes the rows through
//! it as they see it ([`Viewed`]). A row that comes to a vertex held
//! elsewhere owes a look at it ([`Placed::owes`]): the first part that has
//! the vertex drops the row if it is hidden, and no row is told of before.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::io;
use std::iter::repeat_n;
use std::num::NonZeroUsize;
use std::slice;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::{GlobalVertexId, Vgp};

use crate::catalog::layout::Layouts;
use crate::catalog::mark;
use crate::catalog::permit::visible::Visible;
use crate::parsed::Unfit;
use crate::plan::lower::Lowered;
use crate::plan::returned::before;
use crate::plan::{Landing, Slot, Step};
use crate::row::Row;
use crate::run::facts::changed::is_new;
use crate::run::graph::{Graph, Page};
use crate::run::group::Alike;
use crate::run::group::wanted::Wanted;
use crate::run::{Broken, Run, is_within_bounds};
use crate::spread::apart::Apart;
use crate::spread::asked::Asked;
use crate::spread::details::Details;
use crate::spread::list::Place;
use crate::spread::viewed::{Known, Viewed};

const DONE: u8 = 1;
const WANTING: u8 = 2;
const WHOLE: u8 = 3;
const LEFT: u8 = 4;

/// A row and the step it is to take next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    pub step: u32,
    /// The vertex that has to be there, as whoever asks sees the graph, or
    /// the row is none: it was not looked at where the row came to it.
    pub owes: Option<GlobalVertexId>,
    pub row: Row,
}

impl Placed {
    /// `row`, at `step`, which owes nothing.
    pub(crate) const fn new(step: u32, row: Row) -> Self {
        let owes = None;
        Self { step, owes, row }
    }

    /// The step of `steps` that it takes next; `None` when that one wants
    /// the other rows too, or is none.
    fn next<'s>(&self, steps: &'s [Step]) -> Option<&'s Step> {
        let next = steps.get(usize::try_from(self.step).ok()?)?;
        next.is_by_row().then_some(next)
    }

    /// It at the step before, if that makes rows alike one: they may have
    /// come from several places.
    fn among(self, steps: &[Step]) -> Self {
        let before = self.step.checked_sub(1);
        let place = before.and_then(|step| usize::try_from(step).ok());
        let is_alike = |at| matches!(steps.get(at), Some(Step::Alike { .. }));
        match before {
            Some(step) if place.is_some_and(is_alike) => Self { step, ..self },
            _ => self,
        }
    }

    /// Which rows are wanted where it is, before the next of `steps`.
    fn wanted<'s>(&self, steps: &'s [Step]) -> Wanted<'s> {
        let at = usize::try_from(self.step).unwrap_or(usize::MAX);
        Wanted::by(steps.get(at..).unwrap_or_default())
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.step.to_le_bytes());
        out.push(u8::from(self.owes.is_some()));
        let owes = self.owes.iter();
        out.extend(owes.flat_map(|vertex| vertex.to_bits().to_le_bytes()));
        self.row.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            step: reader.read()?,
            owes: match reader.read::<u8>()? {
                0 => None,
                1 => {
                    let vertex = GlobalVertexId::from_bits(reader.read()?);
                    Some(vertex.ok_or(DecodeError::Invalid)?)
                }
                other => return Err(DecodeError::Tag(other)),
            },
            row: Row::decode(reader)?,
        })
    }
}

/// What a row waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// The other rows: it took every step that it takes by itself.
    Done,
    /// A partition held elsewhere.
    Wanting(Vgp),
    /// The whole graph: no one part of it has all that its step reads.
    Whole,
    /// Its turn: the fragment had done enough.
    Left,
}

impl Standing {
    fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Done => out.push(DONE),
            Self::Wanting(vgp) => {
                out.push(WANTING);
                out.extend_from_slice(&vgp.get().to_le_bytes());
            }
            Self::Whole => out.push(WHOLE),
            Self::Left => out.push(LEFT),
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            DONE => Ok(Self::Done),
            WANTING => Ok(Self::Wanting(Vgp::new(reader.read()?))),
            WHOLE => Ok(Self::Whole),
            LEFT => Ok(Self::Left),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What a row waits for that `broken` stopped. All but what this part of
/// the graph does not have is for whoever reads all of it to say.
fn standing<E>(broken: Broken<Apart<E>>) -> Result<Standing, E> {
    match broken {
        Broken::Unread(Apart::Elsewhere(vgp)) => Ok(Standing::Wanting(vgp)),
        Broken::Unread(Apart::Unread(error)) => Err(error),
        Broken::Unread(Apart::Everywhere)
        | Broken::Graph(_)
        | Broken::Fault(_)
        | Broken::Record(_)
        | Broken::Unnumbered
        | Broken::TooMany
        | Broken::Lost
        | Broken::TooMuch
        | Broken::Certain => Ok(Standing::Whole),
    }
}

/// The partition that `row` is read in first when it takes `step`, where that
/// is told without a look at the graph.
fn sets_out(step: &Step, row: &Row) -> Option<Vgp> {
    if let Step::Hop(hop) | Step::Tally(hop, _) = step {
        let vertex = row.held(hop.from).vertex();
        // Nothing is read of one that is not there yet.
        vertex
            .filter(|vertex| !is_new(*vertex))
            .map(GlobalVertexId::vgp)
    } else {
        None
    }
}

/// What to make of a row that wants a partition held elsewhere before it
/// took a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unmoved {
    /// It is to go there.
    Sent,
    /// It was sent for what it wanted first, and wants this too.
    Torn,
}

/// What the rows owe that a step makes of others.
enum Owing {
    /// The vertex in this place, if it is one of these.
    To(Slot, BTreeSet<GlobalVertexId>),
    Nothing,
    /// More than a row can say.
    Unsaid,
}

impl Owing {
    /// What those owe that `step` made of rows that owed nothing, where the
    /// vertices `doubted` were taken for seen.
    fn of(step: &Step, doubted: BTreeSet<GlobalVertexId>) -> Self {
        if doubted.is_empty() {
            return Self::Nothing;
        }
        // The edges of a vertex elsewhere are not here, so of all vertices
        // on a walk only the last may be there.
        let (Step::Hop(hop) | Step::Tally(hop, _)) = step else {
            return Self::Unsaid;
        };
        match hop.to {
            Landing::Fill(slot) => Self::To(slot, doubted),
            // The rows had the vertex before.
            Landing::Meet(_) => Self::Nothing,
        }
    }

    /// `row`, which the step made, at `step`, with what it owes; `None` when
    /// it cannot say.
    fn placed(&self, step: u32, row: Row) -> Option<Placed> {
        let owes = match self {
            Self::Nothing => None,
            Self::To(slot, doubted) => row
                .held(*slot)
                .vertex()
                .filter(|vertex| doubted.contains(vertex)),
            Self::Unsaid => return None,
        };
        Some(Placed { step, owes, row })
    }
}

/// Whether rows on their way are all where a graph can take them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "either they are or some are not")]
pub enum Stage {
    /// They are.
    Over,
    /// Some may go on, where they stopped.
    Paused,
}

/// Of how many rows that go on elsewhere it is told what they show.
const FEW: usize = 256;

/// How many rows take a step together at most, and about how many they are to
/// make of it. What many read is read together, which costs less; but no
/// pause comes before all took the step, and what they made is held at once.
const MOST_TOGETHER: usize = 1 << 7;
const MOST_MADE: usize = 1 << 13;

/// Rows that take a step together.
struct Together {
    /// The step.
    at: u32,
    rows: Vec<Row>,
    before: Before,
}

/// What rows on their way took before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// No step yet.
    Nothing,
    /// Some step.
    Steps,
}

/// The vertices that a graph took for seen since that was last asked.
trait Doubted: Fn() -> BTreeSet<GlobalVertexId> + Send + Sync {}

impl<F: Fn() -> BTreeSet<GlobalVertexId> + Send + Sync> Doubted for F {}

/// What steps read, and what it doubts.
type Source<'run, G, D> = (Run<'run, G>, D);

/// What `step`, which is at `at`, makes of `rows`, none of which owes
/// anything, with what each owes then. When the rows cannot say that, only
/// whoever reads all of the graph can take the step.
async fn tried<E, G>(
    (run, doubted): &mut Source<'_, G, impl Doubted>,
    step: &Step,
    (at, rows): (u32, &[Row]),
) -> Result<Vec<Placed>, Broken<Apart<E>>>
where
    E: Error + Send,
    G: Graph<Error = Apart<E>>,
{
    let found = run.together(step, rows).await;
    // Asked for even when it broke, so that the next step is not told of it.
    let owing = Owing::of(step, doubted());
    let next = at.saturating_add(1);
    let placed = found?.into_iter().map(|row| owing.placed(next, row));
    let placed: Option<_> = placed.collect();
    placed.ok_or(Broken::Unread(Apart::Everywhere))
}

/// Rows on their way through the steps of a plan, some at a time.
#[derive(Debug)]
struct Way {
    unmoved: Unmoved,
    /// Those that wait for the other rows, all at one step.
    done: Vec<Placed>,
    /// Those that wait for others that may be alike, by the step that makes
    /// them one.
    alike: BTreeMap<u32, Alike>,
    came: Vec<(Standing, Placed)>,
    /// The next row is the last. What becomes of one, or of several that go
    /// together, goes on before the rows after it, so few are held at once.
    ahead: Vec<Placed>,
    /// How many of those ahead, from the first, took no step yet.
    unseen: usize,
    /// How many rows each made of a step when some last took it.
    made: BTreeMap<u32, usize>,
}

impl Way {
    /// How many rows there are.
    fn held(&self) -> usize {
        let waiting = self.done.len().saturating_add(self.came.len());
        let waiting = waiting.saturating_add(self.ahead.len());
        self.alike
            .values()
            .map(Alike::len)
            .fold(waiting, usize::saturating_add)
    }

    fn new(mut rows: Vec<Placed>, unmoved: Unmoved) -> Self {
        rows.reverse();
        Self {
            unmoved,
            done: Vec::new(),
            alike: BTreeMap::new(),
            came: Vec::new(),
            unseen: rows.len(),
            made: BTreeMap::new(),
            ahead: rows,
        }
    }

    /// Takes the rows through `steps` as far as `graph` leads, and pauses
    /// once it took `most` steps and made as many rows, both counted
    /// together. The graph took the vertices that `doubted` says for seen
    /// since that was last asked.
    async fn go<E, G>(
        &mut self,
        mut source: Source<'_, G, impl Doubted>,
        steps: &[Step],
        mut most: usize,
    ) -> Result<Stage, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let graph = source.0.graph();
        while is_within_bounds(self.held()) {
            if most == 0 {
                return Ok(Stage::Paused);
            }
            let Some((placed, before)) = self.next() else {
                return Ok(Stage::Over);
            };
            if let Some(vertex) = placed.owes {
                most = most.saturating_sub(1);
                let there = source.0.there(&BTreeSet::from([vertex])).await;
                self.looked(there.map(|there| !there.is_empty()), (placed, before))?;
                continue;
            }
            let Some(step) = placed.next(steps) else {
                self.done(placed, steps);
                continue;
            };
            if let Step::Alike { of, times } = step {
                most = most.saturating_sub(1);
                let alike = self.alike.entry(placed.step);
                alike
                    .or_insert_with(|| Alike::new(of, *times))
                    .add(&placed.row);
                continue;
            }
            let some = self.with_next(graph, step, (placed, before), most);
            let done = self.take(&mut source, step, some).await?;
            most = most.saturating_sub(done);
        }
        Ok(Stage::Over)
    }

    /// What the next row ahead took before.
    const fn before_next(&self) -> Before {
        if self.ahead.len() <= self.unseen {
            Before::Nothing
        } else {
            Before::Steps
        }
    }

    /// The row of `placed`, which took so much `before`, and those right
    /// after it that may take `step`, its next, together with it: no more
    /// than `most`, all of which took nothing before or none. One that owes a
    /// look at a vertex takes no step before that.
    fn with_next<G: Graph>(
        &mut self,
        graph: &G,
        step: &Step,
        (placed, before): (Placed, Before),
        most: usize,
    ) -> Together {
        let at = placed.step;
        let made = self.made.get(&at).copied().unwrap_or_default().max(1);
        let fit = MOST_MADE.checked_div(made).unwrap_or_default();
        let most = most.min(fit).min(MOST_TOGETHER);
        let is_there = |row: &Row| sets_out(step, row).is_none_or(|vgp| graph.has(vgp));
        let most = if is_there(&placed.row) { most } else { 1 };
        let mut rows = vec![placed.row];
        while rows.len() < most && before == self.before_next() {
            let fits =
                |next: &mut Placed| next.step == at && next.owes.is_none() && is_there(&next.row);
            let Some(next) = self.ahead.pop_if(fits) else {
                break;
            };
            rows.push(next.row);
            self.unseen = self.unseen.min(self.ahead.len());
        }
        Together { at, rows, before }
    }

    /// Has `some` take `step`: how many took it and how many rows they made,
    /// both counted together. When they cannot together, or make too many,
    /// they take it one by one.
    async fn take<E, G>(
        &mut self,
        source: &mut Source<'_, G, impl Doubted>,
        step: &Step,
        some: Together,
    ) -> Result<usize, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let taking = some.rows.len();
        match tried(source, step, (some.at, &some.rows)).await {
            Ok(found) => {
                let made = found.len().div_ceil(taking.max(1));
                let _before = self.made.insert(some.at, made);
                if taking > 1 && found.len() > MOST_MADE {
                    return self.apart(source, step, some).await;
                }
                Ok(taking.saturating_add(self.came_to(found)))
            }
            // It may be so of only one of them.
            Err(_) if taking > 1 => self.apart(source, step, some).await,
            Err(broken) => {
                let standing = standing(broken)?;
                for row in some.rows {
                    self.stopped(some.before, Placed::new(some.at, row), standing);
                }
                Ok(taking)
            }
        }
    }

    /// As [`Self::take`], one by one until these made many rows. The rest are
    /// ahead again.
    async fn apart<E, G>(
        &mut self,
        source: &mut Source<'_, G, impl Doubted>,
        step: &Step,
        some: Together,
    ) -> Result<usize, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let Together { at, rows, before } = some;
        let mut rows = rows.into_iter();
        let mut found = Vec::new();
        let mut taken = 0_usize;
        for row in rows.by_ref() {
            match tried(source, step, (at, slice::from_ref(&row))).await {
                Ok(more) => found.extend(more),
                Err(broken) => self.stopped(before, Placed::new(at, row), standing(broken)?),
            }
            taken = taken.saturating_add(1);
            if found.len() > MOST_MADE {
                break;
            }
        }
        let rest = rows.rev().map(|row| Placed::new(at, row));
        self.ahead.extend(rest);
        if before == Before::Nothing {
            self.unseen = self.ahead.len();
        }
        Ok(taken.saturating_add(self.came_to(found)))
    }

    /// Has the rows `found` go on before the others: how many they are.
    fn came_to(&mut self, found: Vec<Placed>) -> usize {
        let made = found.len();
        self.ahead.extend(found.into_iter().rev());
        made
    }

    /// Has `placed`, which did not get on by itself and took so much `before`,
    /// wait as `standing` says.
    fn stopped(&mut self, before: Before, placed: Placed, standing: Standing) {
        let is_torn = before == Before::Nothing && self.unmoved == Unmoved::Torn;
        let waits = if is_torn { Standing::Whole } else { standing };
        self.came.push((waits, placed));
    }

    /// Has `placed`, which took so much `before`, go on if the vertex that it
    /// owes a look at is there: it is none if not. Where that could not be
    /// read, it waits.
    fn looked<E>(
        &mut self,
        is_there: Result<bool, Broken<Apart<E>>>,
        (placed, before): (Placed, Before),
    ) -> Result<(), E> {
        match is_there {
            Ok(true) => self.ahead.push(Placed {
                owes: None,
                ..placed
            }),
            Ok(false) => {}
            Err(broken) => self.stopped(before, placed, standing(broken)?),
        }
        Ok(())
    }

    /// The row to go on with, and what it took before. Those that wait for
    /// others alike go on once no more can come: when none is ahead, and none
    /// waits so before them.
    fn next(&mut self) -> Option<(Placed, Before)> {
        if self.ahead.is_empty()
            && let Some((step, alike)) = self.alike.pop_first()
        {
            let rows = alike.into_rows().into_iter().rev();
            let next = step.saturating_add(1);
            self.ahead.extend(rows.map(|row| Placed::new(next, row)));
        }
        let before = self.before_next();
        let next = self.ahead.pop()?;
        self.unseen = self.unseen.min(self.ahead.len());
        Some((next, before))
    }

    /// Has `placed` wait for the other rows: for none on their way, if it
    /// was the last that is wanted.
    fn done(&mut self, placed: Placed, steps: &[Step]) {
        let wanted = placed.wanted(steps);
        self.done.push(placed);
        if wanted.is_met_by(self.done.len()) {
            self.came.clear();
            self.ahead.clear();
        }
    }

    /// Leaves out those of the rows that wait for the others that `steps` have
    /// no use for.
    fn choose(&mut self, steps: &[Step]) {
        if let Some(first) = self.done.first() {
            let (step, wanted) = (first.step, first.wanted(steps));
            let done = std::mem::take(&mut self.done).into_iter();
            let kept = wanted.of(done.map(|placed| placed.row).collect());
            let kept = kept.into_iter().map(|row| Placed::new(step, row));
            self.done.extend(kept);
        }
    }

    /// What the rows hold that may be in the places `after` all of `steps`:
    /// first those that wait for the others, then a few of those that go on
    /// elsewhere and may never come there.
    fn returned(&self, steps: &[Step], after: &BTreeSet<Slot>) -> Vec<Cow<'_, Value>> {
        let mut places: BTreeMap<u32, BTreeSet<Slot>> = BTreeMap::new();
        let going = self.came.iter().map(|(_, placed)| placed);
        let mut held = Vec::new();
        for placed in self.done.iter().chain(going.take(FEW)) {
            let slots = places.entry(placed.step).or_insert_with(|| {
                let at = usize::try_from(placed.step).unwrap_or(usize::MAX);
                before(steps.get(at..).unwrap_or_default(), after.clone())
            });
            held.extend(slots.iter().map(|slot| placed.row.held(*slot).value()));
        }
        held
    }

    /// Where the rows came to that `steps` have a use for.
    fn finish(self, steps: &[Step]) -> Carried {
        let first = self.done.first();
        let (step, wanted) = first.map_or((0, Wanted::All), |placed| {
            (placed.step, placed.wanted(steps))
        });
        let done = self.done.into_iter().map(|placed| placed.row).collect();
        let done = wanted.of(done).into_iter();
        let done = done.map(|row| (Standing::Done, Placed::new(step, row)));
        let mut came: Vec<_> = done.chain(self.came).collect();
        let alike = self.alike.into_iter().flat_map(|(at, alike)| {
            let rows = alike.into_rows().into_iter();
            rows.map(move |row| Placed::new(at.saturating_add(1), row))
        });
        let left = self.ahead.into_iter().rev().chain(alike);
        came.extend(left.map(|placed| (Standing::Left, placed)));
        Carried {
            rows: came,
            ..Carried::default()
        }
    }
}

/// Where `rows` come to in `steps`, as far as the graph of `run` leads.
pub(crate) async fn advance<E, G>(
    run: Run<'_, G>,
    steps: &[Step],
    rows: Vec<Placed>,
) -> Result<Carried, E>
where
    E: Error + Send,
    G: Graph<Error = Apart<E>>,
{
    let rows = rows.into_iter().map(|placed| placed.among(steps)).collect();
    let mut way = Way::new(rows, Unmoved::Sent);
    let whole = (run, BTreeSet::new);
    let _over = way.go(whole, steps, usize::MAX).await?;
    Ok(way.finish(steps))
}

/// Whether a row owes a look at a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Due {
    /// It does, and takes no step before.
    Owed,
    Paid,
}

/// How far some rows are that have steps ahead: how many are at each step,
/// those apart that owe something before it.
///
/// One that any of them moved on from is another: the first step that a row
/// left has fewer, for only rows before it could have come to it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mark(BTreeMap<(u32, Due), usize>);

impl Mark {
    /// That of these rows and `placed`.
    fn and(mut self, placed: &Placed) -> Self {
        let due = placed.owes.map_or(Due::Paid, |_| Due::Owed);
        let there = self.0.entry((placed.step, due)).or_default();
        *there = there.saturating_add(1);
        self
    }
}

/// Appends what is `seen` of a graph, if not all of it.
pub(super) fn encode_seen(seen: Option<&Visible>, out: &mut Vec<u8>) -> io::Result<()> {
    out.push(u8::from(seen.is_some()));
    seen.map_or(Ok(()), |seen| seen.encode(out))
}

/// Reads what [`encode_seen`] wrote.
pub(super) fn decode_seen(reader: &mut Reader<'_>) -> Result<Option<Visible>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => Ok(Some(Visible::decode(reader)?)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Part of a query: some of the rows on their way through a list of its
/// steps, the steps before each, and the partition that each wants next.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    asked: Asked,
    /// What is seen of the graph, if not all of it, and the mark of
    /// the indexes that the query goes by.
    seen: Option<Visible>,
    list: Place,
    rows: Vec<(Vgp, Placed)>,
}

impl Fragment {
    /// The steps in `list` of the query `asked`, from `rows` on.
    pub(crate) const fn new(asked: Asked, list: Place, rows: Vec<(Vgp, Placed)>) -> Self {
        Self {
            asked,
            seen: None,
            list,
            rows,
        }
    }

    /// It, for whoever sees what is `visible` of the graph.
    pub(crate) fn seen_as(self, visible: Visible) -> Self {
        let seen = Some(visible);
        Self { seen, ..self }
    }

    /// How far its rows are.
    pub(crate) fn mark(&self) -> Mark {
        let rows = self.rows.iter();
        rows.fold(Mark::default(), |mark, (_, placed)| mark.and(placed))
    }

    /// The partitions its rows want.
    pub fn partitions(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.rows.iter().map(|(vgp, _)| *vgp)
    }

    /// Its rows by what `holder` says of the partitions they want, at most
    /// `most` together.
    ///
    /// # Errors
    ///
    /// The first of `holder`.
    pub fn divided<K: Copy + Ord, E>(
        self,
        most: NonZeroUsize,
        holder: impl Fn(Vgp) -> Result<K, E>,
    ) -> Result<Vec<(K, Self)>, E> {
        let mut held: BTreeMap<K, Vec<_>> = BTreeMap::new();
        for (vgp, placed) in self.rows {
            held.entry(holder(vgp)?).or_default().push((vgp, placed));
        }
        let mut parts = Vec::new();
        for (part, rows) in held {
            let mut rows = rows.into_iter().peekable();
            while rows.peek().is_some() {
                let some = Self {
                    asked: self.asked.clone(),
                    seen: self.seen.clone(),
                    list: self.list.clone(),
                    rows: rows.by_ref().take(most.get()).collect(),
                };
                parts.push((part, some));
            }
        }
        Ok(parts)
    }

    /// Its bytes.
    ///
    /// # Errors
    ///
    /// When it has more rows than a length can say, or a value among them
    /// has no bytes.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.asked.encode(&mut out)?;
        encode_seen(self.seen.as_ref(), &mut out)?;
        self.list.encode(&mut out)?;
        put_count(&mut out, self.rows.len())?;
        for (vgp, placed) in &self.rows {
            out.extend_from_slice(&vgp.get().to_le_bytes());
            placed.encode(&mut out)?;
        }
        Ok(out)
    }

    /// The fragment that `bytes` are.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let asked = Asked::decode(&mut reader)?;
        let seen = decode_seen(&mut reader)?;
        let list = Place::decode(&mut reader)?;
        let rows = (0..reader.read::<u32>()?)
            .map(|_| Ok((Vgp::new(reader.read()?), Placed::decode(&mut reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        reader.finish()?;
        Ok(Self {
            asked,
            seen,
            list,
            rows,
        })
    }
}

/// The rows of a [`Fragment`] on their way through a part of the graph.
#[derive(Debug)]
pub struct Going {
    /// A partition that is there, until its mark is read.
    unmarked: Option<Vgp>,
    /// What it says of the indexes.
    indexes: Option<mark::Mark>,
    /// What is seen of the graph, if not all of it, and what
    /// the query goes by there.
    seen: Option<(Visible, Known)>,
    trail: Trail,
}

/// Rows on their way through steps, and what is told of them.
#[derive(Debug)]
struct Trail {
    /// How what it meets has its properties with it.
    layouts: Layouts,
    steps: Vec<Step>,
    /// The places after them whose elements may be in the answer.
    returned: BTreeSet<Slot>,
    /// What it shows of the graph, once they all came as far as they can.
    details: Option<Details>,
    way: Way,
}

impl Trail {
    /// As [`Going::go`], in `graph` as it is seen, which took the vertices
    /// that `doubted` says for seen.
    async fn go<E, G>(
        &mut self,
        (graph, doubted): (&G, impl Fn() -> BTreeSet<GlobalVertexId> + Send + Sync),
        most: usize,
    ) -> Result<Stage, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let run = Run::new(graph, self.layouts.clone());
        let stage = self.way.go((run, doubted), &self.steps, most).await?;
        if stage == Stage::Over {
            self.way.choose(&self.steps);
            let returned = self.way.returned(&self.steps, &self.returned);
            self.details =
                Some(Details::of(graph, self.layouts.clone(), returned.into_iter()).await?);
        }
        Ok(stage)
    }
}

impl Going {
    /// Sets the rows of `fragment` on their way.
    ///
    /// # Errors
    ///
    /// [`Unfit`] when its query cannot be asked.
    pub fn begin(fragment: Fragment) -> Result<Self, Unfit> {
        let first = fragment.partitions().next();
        let Fragment {
            asked,
            seen,
            list,
            rows,
        } = fragment;
        let Lowered {
            mut plan, layouts, ..
        } = asked.lowered()?;
        let columns = plan.columns.iter().map(|(_, slot)| *slot).collect();
        let returned = list.returned(&mut plan.steps, columns);
        let rows = rows.into_iter().map(|(_, placed)| placed).collect();
        Ok(Self {
            unmarked: first,
            indexes: None,
            seen: seen.map(|visible| (visible, Known::new(asked.mark(), layouts.clone()))),
            trail: Trail {
                layouts,
                steps: list.of(plan.steps),
                returned,
                details: None,
                way: Way::new(rows, Unmoved::Torn),
            },
        })
    }

    /// Takes each row as far as `graph`, a part of the whole, leads, and
    /// pauses once it took `most` steps and made as many rows, both counted
    /// together: call it again, with the graph as of the same moment, for
    /// the rest.
    ///
    /// It says of no row that it fails: such a row is handed back for
    /// whoever sees all of the graph. What it comes to, the order of the
    /// rows included, depends on nothing but the fragment, the graph and
    /// how often it paused after how much.
    ///
    /// # Errors
    ///
    /// Why the graph could not be read.
    pub async fn go<E, G>(&mut self, graph: &G, most: usize) -> Result<Stage, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        if let Some(partition) = self.unmarked.take() {
            self.indexes = marked(graph, partition).await?;
        }
        let Some((visible, known)) = &self.seen else {
            return self.trail.go((graph, BTreeSet::new), most).await;
        };
        let viewed = Viewed::part(visible, known, graph);
        self.trail.go((&viewed, || viewed.doubted()), most).await
    }

    /// Where the rows came to, those that may go on among them.
    #[must_use]
    pub fn finish(self) -> Carried {
        Carried {
            indexes: self.indexes,
            details: self.trail.details.unwrap_or_default(),
            ..self.trail.way.finish(&self.trail.steps)
        }
    }
}

/// What `partition` of `graph` says of the indexes, if it is there: a query
/// that finds its first vertex by an id reads no other mark, and is to learn
/// of new ones too.
async fn marked<E, G>(graph: &G, partition: Vgp) -> Result<Option<mark::Mark>, E>
where
    E: Error + Send,
    G: Graph<Error = Apart<E>>,
{
    match graph.paged(&[Page::nothing(partition)]).await {
        Ok(found) => Ok(found.first().map(|page| page.mark)),
        Err(Apart::Elsewhere(_) | Apart::Everywhere) => Ok(None),
        Err(Apart::Unread(error)) => Err(error),
    }
}

impl FromIterator<Self> for Carried {
    /// What several parts of a graph made of their rows.
    fn from_iter<I: IntoIterator<Item = Self>>(iter: I) -> Self {
        let mut all = Self::default();
        for part in iter {
            all.indexes = all.indexes.max(part.indexes);
            all.rows.extend(part.rows);
            all.details.extend(part.details);
        }
        all
    }
}

/// Where the rows of a fragment came to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Carried {
    /// The newest mark that a part of the graph said it has.
    indexes: Option<mark::Mark>,
    rows: Vec<(Standing, Placed)>,
    /// What the answer may show of the graph.
    details: Details,
}

impl Carried {
    /// The last rows of a query, of a graph that has `indexes`, with
    /// `details` of what they show.
    pub(super) fn done(rows: Vec<Row>, indexes: mark::Mark, details: Details) -> Self {
        let rows = rows
            .into_iter()
            .map(|row| (Standing::Done, Placed::new(0, row)));
        Self {
            indexes: Some(indexes),
            rows: rows.collect(),
            details,
        }
    }

    /// That whoever asked a whole query of a part of the graph is to see to
    /// it: the part is not to do so much.
    #[must_use]
    pub fn declined() -> Self {
        Self {
            rows: vec![(Standing::Whole, Placed::new(0, Row::default()))],
            ..Self::default()
        }
    }

    /// The last rows of a query, if they are.
    pub(super) fn into_done(self) -> Option<Vec<Row>> {
        let rows = self.rows.into_iter();
        let done =
            rows.map(|(standing, placed)| (standing == Standing::Done).then_some(placed.row));
        done.collect()
    }

    /// How far its rows are; `None` once one waits for something else than
    /// a part of the graph to take it on.
    pub(crate) fn mark(&self) -> Option<Mark> {
        let mut rows = self.rows.iter();
        rows.try_fold(Mark::default(), |mark, (standing, placed)| match standing {
            Standing::Wanting(_) | Standing::Left => Some(mark.and(placed)),
            Standing::Done | Standing::Whole => None,
        })
    }

    /// The newest mark of the graph that they met.
    pub(crate) const fn indexes(&self) -> Option<mark::Mark> {
        self.indexes
    }

    /// What was told of the graph beside the rows.
    pub(crate) fn take_details(&mut self) -> Details {
        std::mem::take(&mut self.details)
    }

    /// The rows, and what each waits for.
    pub(crate) fn into_rows(self) -> Vec<(Standing, Placed)> {
        self.rows
    }

    /// Its bytes.
    ///
    /// # Errors
    ///
    /// As [`Fragment::encode`].
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        // Many rows that wait for the others may be alike by now.
        let mut entries: Vec<(Standing, u32, Vec<u8>)> = Vec::new();
        let mut done: HashMap<Vec<u8>, usize> = HashMap::new();
        for (standing, placed) in &self.rows {
            let mut bytes = Vec::new();
            placed.encode(&mut bytes)?;
            let next = entries.len();
            let place = if *standing == Standing::Done {
                *done.entry(bytes.clone()).or_insert(next)
            } else {
                next
            };
            if let Some((_, times, _)) = entries.get_mut(place) {
                *times = times.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;
            } else {
                entries.push((*standing, 1, bytes));
            }
        }
        let mut out = Vec::new();
        out.push(u8::from(self.indexes.is_some()));
        out.extend(self.indexes.iter().flat_map(|mark| mark.encode()));
        put_count(&mut out, entries.len())?;
        for (standing, times, placed) in entries {
            standing.encode(&mut out);
            if standing == Standing::Done {
                out.extend_from_slice(&times.to_le_bytes());
            }
            out.extend_from_slice(&placed);
        }
        self.details.encode(&mut out)?;
        Ok(out)
    }

    /// What `bytes` say.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when they say nothing of the kind, or of more rows
    /// than a query may have.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let indexes = match reader.read::<u8>()? {
            0 => None,
            1 => Some(mark::Mark::read(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let mut rows = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let standing = Standing::decode(&mut reader)?;
            let times = match standing {
                Standing::Done => reader.read::<u32>()?,
                Standing::Wanting(_) | Standing::Whole | Standing::Left => 1,
            };
            let times = usize::try_from(times).map_err(|_| DecodeError::Invalid)?;
            if !is_within_bounds(times.saturating_add(rows.len())) {
                return Err(DecodeError::Invalid);
            }
            let placed = Placed::decode(&mut reader)?;
            rows.extend(repeat_n((standing, placed), times));
        }
        let details = Details::decode(&mut reader)?;
        reader.finish()?;
        Ok(Self {
            indexes,
            rows,
            details,
        })
    }
}

#[cfg(test)]
mod together;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::convert::Infallible;
    use std::marker::PhantomData;

    use futures_util::FutureExt as _;
    use leaph_gql::Value;
    use oleaph_codec::DecodeError;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Carried, Going, Placed, Standing, Trail, Unmoved, Way, advance};
    use crate::Graph as _;
    use crate::catalog::layout::Layouts;
    use crate::catalog::mark::Mark;
    use crate::plan::expr::Expr;
    use crate::plan::{Repeats, Slot, Step};
    use crate::row::Row;
    use crate::run::Run;
    use crate::spread::{Apart, Nowhere};

    fn placed(held: i64) -> Placed {
        Placed::new(3, Row::of([(Slot::FIRST, Value::Int64(held))]))
    }

    fn carried(rows: Vec<(Standing, Placed)>) -> Carried {
        Carried {
            rows,
            ..Carried::default()
        }
    }

    fn owing(held: i64) -> Placed {
        let owes = GlobalVertexId::from_bits(7);
        Placed {
            owes,
            ..placed(held)
        }
    }

    #[test]
    fn a_row_says_which_vertex_it_owes_a_look_at() {
        let all = carried(vec![
            (Standing::Left, owing(1)),
            (Standing::Whole, placed(2)),
        ]);
        let mut bytes = all.encode().unwrap();
        assert_eq!(Carried::decode(&bytes), Ok(all));
        // Past no mark, the count of rows, the tag and the step.
        assert_eq!(bytes[10], 1);
        bytes[10] = 2;
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn a_row_that_owes_no_more_went_on() {
        let mark = |placed: Placed| carried(vec![(Standing::Left, placed)]).mark();
        assert_eq!(mark(owing(1)), mark(owing(2)));
        assert_ne!(mark(owing(1)), mark(placed(1)));
    }

    #[test]
    fn a_row_that_owes_waits_before_it_is_done() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let rows = vec![placed(1), owing(1)];
        let run = Run::new(&nowhere, Layouts::default());
        let Ok(carried) = advance(run, &[], rows).now_or_never().unwrap();
        let vgp = owing(1).owes.unwrap().vgp();
        let waits = [
            (Standing::Done, placed(1)),
            (Standing::Wanting(vgp), owing(1)),
        ];
        assert_eq!(carried.rows, waits);
    }

    #[test]
    fn of_several_parts_the_newest_mark_is_told() {
        let [old, new] = [2_u64, 300].map(|mark| Mark::decode(Some(&mark.to_le_bytes())).unwrap());
        let of = |indexes| Carried {
            indexes,
            ..carried(vec![(Standing::Left, placed(1))])
        };
        let all: Carried = [Some(old), Some(new), None].map(of).into_iter().collect();
        assert_eq!((all.indexes(), all.rows.len()), (Some(new), 3));
        assert_eq!(Carried::decode(&all.encode().unwrap()), Ok(all));
        let mut bytes = carried(Vec::new()).encode().unwrap();
        bytes[0] = 2;
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn where_rows_came_to_is_told_with_the_mark_met_on_the_way() {
        let mark = Mark::decode(Some(&3_u64.to_le_bytes())).unwrap();
        let going = Going {
            unmarked: None,
            indexes: Some(mark),
            seen: None,
            trail: Trail {
                layouts: Layouts::default(),
                steps: Vec::new(),
                returned: BTreeSet::new(),
                details: None,
                way: Way::new(Vec::new(), Unmoved::Torn),
            },
        };
        assert_eq!(going.finish().indexes(), Some(mark));
    }

    #[test]
    fn rows_that_are_alike_and_done_are_told_once() {
        let done = |held| (Standing::Done, placed(held));
        let wanting = (Standing::Wanting(Vgp::new(7)), placed(1));
        let alike = carried(vec![done(1); 1000]).encode().unwrap();
        let one = carried(vec![done(1)]).encode().unwrap();
        assert_eq!(alike.len(), one.len());
        let mixed = vec![done(2), wanting.clone(), done(1), wanting.clone(), done(2)];
        let told = Carried::decode(&carried(mixed).encode().unwrap());
        let together = vec![done(2), done(2), wanting.clone(), done(1), wanting];
        assert_eq!(told, Ok(carried(together)));
    }

    #[test]
    fn rows_that_come_from_several_places_go_on_as_one() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let alike = Step::Alike {
            of: vec![Slot::FIRST],
            times: None,
        };
        let row = |held| Placed::new(1, placed(held).row);
        let rows = vec![row(1), row(2), row(1)];
        let run = Run::new(&nowhere, Layouts::default());
        let Ok(carried) = advance(run, &[alike], rows).now_or_never().unwrap();
        let done = [1, 2].map(|held| (Standing::Done, row(held)));
        assert_eq!(carried.rows, done);
    }

    #[test]
    fn only_rows_that_are_of_use_stay() {
        let columns = vec![(Slot::FIRST, Expr::Bound(Slot::FIRST))];
        let steps = [Step::Project(columns, Repeats::Dropped)];
        let row = |held| Placed::new(0, placed(held).row);
        let mut way = Way::new(Vec::new(), Unmoved::Sent);
        way.done = vec![row(1), row(1), row(2), row(1)];
        way.choose(&steps);
        assert_eq!(way.done, [row(1), row(2)]);
    }

    #[test]
    fn a_part_that_holds_nothing_does_not_list_a_graph() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        assert!(!nowhere.has(Vgp::new(0)));
        let vertices = nowhere.vertices(None).now_or_never().unwrap();
        assert!(matches!(vertices, Err(Apart::Everywhere)), "{vertices:?}");
        let listing = nowhere.listing(&[]).now_or_never().unwrap();
        assert!(matches!(listing, Err(Apart::Everywhere)), "{listing:?}");
    }

    #[test]
    fn more_rows_than_a_query_may_have_stop() {
        let standing = |rows: usize| {
            let nowhere = Nowhere::<Infallible>(PhantomData);
            let rows = vec![placed(1); rows];
            let run = Run::new(&nowhere, Layouts::default());
            let Ok(carried) = advance(run, &[], rows).now_or_never().unwrap();
            carried.rows.first().map(|(standing, _)| *standing)
        };
        assert_eq!(standing(1 << 20), Some(Standing::Done));
        assert_eq!(standing((1 << 20) + 1), Some(Standing::Left));
    }

    #[test]
    fn more_rows_than_a_query_may_have_are_none() {
        let mut bytes = carried(vec![(Standing::Done, placed(1))]).encode().unwrap();
        // How often it comes, past no mark, the count of rows and the tag.
        let (times, most) = (6..10, 1_u32 << 20);
        bytes[times.clone()].copy_from_slice(&most.to_le_bytes());
        assert_eq!(
            Carried::decode(&bytes).map(|told| told.rows.len()),
            Ok(1 << 20)
        );
        bytes[times].copy_from_slice(&(most + 1).to_le_bytes());
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Invalid));
    }
}
