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
//! fragment = question place count u32 (u32(vgp) placed)* afar
//! placed   = as [`carried`](super::carried)
//! question = as [`question`](super::question)
//! afar     = as [`afar`](crate::run::facts::afar)
//! ```
//!
//! A part also tells of its vertices what the hops ahead of a row want to
//! know ([`Briefing`]), which goes with the rows from then on.
//!
//! For whoever does not see all of the graph, a part takes the rows through
//! it as they see it ([`Viewed`]). A row that comes to a vertex held
//! elsewhere owes a look at it ([`Placed::owes`]): the first part that has
//! the vertex drops the row if it is hidden, and no row is told of before.

mod briefing;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io;
use std::num::NonZeroUsize;
use std::slice;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::{GlobalVertexId, Vgp};

use self::briefing::Briefing;
use crate::catalog::layout::Layouts;
use crate::catalog::mark;
use crate::catalog::permit::visible::Visible;
use crate::parsed::Unfit;
use crate::plan::given::Given;
use crate::plan::lower::Lowered;
use crate::plan::{Landing, Slot, Step, Walks};
use crate::row::Row;
use crate::run::facts::afar::Afar;
use crate::run::facts::changed::is_new;
use crate::run::facts::gathered::is_within_bounds;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::graph::{Graph, Page};
use crate::run::group::Alike;
use crate::run::group::wanted::Wanted;
use crate::run::{Broken, Run};
use crate::spread::apart::Apart;
use crate::spread::asked::Asked;
use crate::spread::carried::{Carried, Mark, Placed, Standing};
use crate::spread::details::Details;
use crate::spread::list::Place;
use crate::spread::question::{Posed, Question};
use crate::spread::returned::before;
use crate::spread::tallied::Tallied;
use crate::spread::viewed::{Known, Viewed};
use oleaph_shares::{Lease, Room};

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
        | Broken::Certain
        | Broken::Unheard => Ok(Standing::Whole),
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
        // One that is looked for from both ends may meet in a vertex that is
        // elsewhere, in the middle of a walk.
        if hop.reach.walks().is_some_and(Walks::are_from_both_ends) {
            return Self::Unsaid;
        }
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

/// Rows are counted again once more than one in so many bytes of them are of
/// rows that are gone.
const GONE: usize = 4;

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
    /// What they all take, and those that they were made of since that was last
    /// counted.
    lease: Lease,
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
            lease: Lease::default(),
        }
    }

    /// Counts what the rows take by `lease` from now on.
    fn count(&mut self, lease: Lease) {
        let came = self.came.iter().map(|(_, placed)| placed);
        let rows = self.done.iter().chain(came).chain(&self.ahead);
        let rows = Weigh::weigh_all(rows.map(|placed| &placed.row));
        let bytes = rows.saturating_add(Weigh::weigh_all(self.alike.values()));
        self.lease = lease;
        self.lease.owe(bytes);
    }

    /// Has the rows ahead take their next steps where there is room for them: with
    /// whoever sees all of the graph, who fails if there is none.
    fn hand_back(&mut self, steps: &[Step]) {
        for placed in std::mem::take(&mut self.ahead).into_iter().rev() {
            match (placed.next(steps), placed.owes) {
                (Some(_), _) => self.came.push((Standing::Whole, placed)),
                (None, None) => self.done(placed, steps),
                (None, Some(_)) => self.came.push((Standing::Left, placed)),
            }
        }
        self.unseen = 0;
    }

    /// Whether there is room for the rows. Those that others were made of are counted
    /// with them, until that is too much and they are a good part of it.
    fn is_roomy(&mut self) -> bool {
        if self.lease.settle().is_ok() {
            return true;
        }
        let before = self.lease.bytes();
        self.count(self.lease.beside());
        let gone = before.saturating_sub(self.lease.bytes());
        gone > before.checked_div(GONE).unwrap_or_default() && self.lease.settle().is_ok()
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
        self.count(source.0.lease());
        while is_within_bounds(self.held()) {
            if !self.is_roomy() {
                self.hand_back(steps);
                return Ok(Stage::Over);
            }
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
        self.lease
            .owe(Weigh::weigh_all(found.iter().map(|placed| &placed.row)));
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

    /// Has `briefing` learn from the graph of `run` what the rows want to know
    /// that go on elsewhere.
    async fn brief<E, G>(&self, run: &Run<'_, G>, briefing: &mut Briefing) -> Result<(), E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        briefing.hear(run, &self.came).await
    }

    /// Where the rows came to that `steps` have a use for.
    fn finish(self, steps: &[Step]) -> Vec<(Standing, Placed)> {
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
        came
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
    let came = way.finish(steps);
    Ok(Carried::of(came, None, Details::default(), Afar::default()))
}

/// Part of a query: some of the rows on their way through a list of its
/// steps, the steps before each, and the partition that each wants next.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    question: Question,
    list: Place,
    rows: Vec<(Vgp, Placed)>,
    /// What other parts of the graph told of theirs.
    afar: Afar,
}

impl Fragment {
    /// The steps in `list` of the query `asked`, from `rows` on, which may have
    /// a use for what is known `afar`.
    pub(crate) const fn new(
        asked: Asked,
        list: Place,
        rows: Vec<(Vgp, Placed)>,
        afar: Afar,
    ) -> Self {
        Self {
            question: Question::new(asked),
            list,
            rows,
            afar,
        }
    }

    /// It, for whoever sees what is `visible` of the graph.
    pub(crate) fn seen_as(self, visible: Visible) -> Self {
        let question = self.question.seen_as(visible);
        Self { question, ..self }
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
    /// `most` together, each with what is known afar that is of use to them.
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
            let is_held =
                |vertex: GlobalVertexId| holder(vertex.vgp()).is_ok_and(|holder| holder == part);
            while rows.peek().is_some() {
                let rows: Vec<_> = rows.by_ref().take(most.get()).collect();
                let going = rows.iter().map(|(_, placed)| (placed.step, &placed.row));
                let some = Self {
                    question: self.question.clone(),
                    list: self.list.clone(),
                    afar: self.afar.worth_telling(going, is_held),
                    rows,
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
        self.question.write(&mut out)?;
        self.list.encode(&mut out)?;
        put_count(&mut out, self.rows.len())?;
        for (vgp, placed) in &self.rows {
            vgp.encode(&mut out);
            placed.encode(&mut out)?;
        }
        self.afar.encode(&mut out)?;
        Ok(out)
    }

    /// The fragment that `bytes` are.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let question = Question::read(&mut reader)?;
        let list = Place::decode(&mut reader)?;
        let rows = (0..reader.read::<u32>()?)
            .map(|_| Ok((Vgp::decode(&mut reader)?, Placed::decode(&mut reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        let afar = Afar::decode(&mut reader)?;
        reader.finish()?;
        Ok(Self {
            question,
            list,
            rows,
            afar,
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
    /// How many vertices and edges were read so far.
    read: u64,
}

/// Rows on their way through steps, and what is told of them.
#[derive(Debug)]
struct Trail {
    /// The values of the query's parameters.
    given: Given,
    /// How what it meets has its properties with it.
    layouts: Layouts,
    steps: Vec<Step>,
    /// The places after them whose elements may be in the answer.
    returned: BTreeSet<Slot>,
    /// What it shows of the graph, once they all came as far as they can.
    details: Option<Details>,
    /// What other parts of the graph told of theirs.
    afar: Arc<Afar>,
    /// What those are told that the rows go on to.
    briefing: Briefing,
    way: Way,
    /// The memory for it.
    room: Room,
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
        let run = || {
            let run = Run::new(graph, self.layouts.clone()).given(self.given.clone());
            let run = run.hearing(Arc::clone(&self.afar));
            run.in_room(&self.room)
        };
        let stage = self.way.go((run(), doubted), &self.steps, most).await?;
        self.way.brief(&run(), &mut self.briefing).await?;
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
            question,
            list,
            rows,
            afar,
        } = fragment;
        let (prepared, given, seen) = Posed::new(question)?.into_parts();
        let Lowered { plan, layouts, .. } = &prepared.lowered;
        let (mut plan, layouts) = (plan.clone(), layouts.clone());
        let columns = plan.columns.iter().map(|(_, slot)| *slot).collect();
        let returned = list.returned(&mut plan.steps, columns);
        let rows = rows.into_iter().map(|(_, placed)| placed).collect();
        let steps = list.of(plan.steps);
        Ok(Self {
            unmarked: first,
            indexes: None,
            seen,
            trail: Trail {
                given,
                layouts,
                briefing: Briefing::of(&steps),
                steps,
                returned,
                details: None,
                afar: Arc::new(afar),
                way: Way::new(rows, Unmoved::Torn),
                room: Room::default(),
            },
            read: 0,
        })
    }

    /// The same, which takes its memory of `room`. Rows that find none stop, and
    /// are handed back as they are.
    #[must_use]
    pub fn in_room(self, room: Room) -> Self {
        let trail = Trail { room, ..self.trail };
        Self { trail, ..self }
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
        let graph = Tallied::new(graph);
        let stage = if let Some((visible, known)) = &self.seen {
            let viewed = Viewed::part(visible, known, &graph);
            let doubted = || viewed.doubted();
            self.trail.go((&viewed, doubted), most).await?
        } else {
            self.trail.go((&graph, BTreeSet::new), most).await?
        };
        self.read = self.read.saturating_add(graph.rows());
        Ok(stage)
    }

    /// Where the rows came to, those that may go on among them.
    #[must_use]
    pub fn finish(self) -> Carried {
        let rows = self.trail.way.finish(&self.trail.steps);
        let details = self.trail.details.unwrap_or_default();
        let told = self.trail.briefing.into_told();
        Carried::of(rows, self.indexes, details, told).reading(self.read)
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

#[cfg(test)]
mod together;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::convert::Infallible;
    use std::marker::PhantomData;

    use futures_util::FutureExt as _;
    use leaph_gql::Value;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Arc, Briefing, Going, Placed, Standing, Trail, Unmoved, Way, advance};
    use crate::Graph as _;
    use crate::catalog::layout::Layouts;
    use crate::catalog::mark::Mark;
    use crate::plan::expr::Expr;
    use crate::plan::{Repeats, Slot, Step};
    use crate::row::Row;
    use crate::run::Run;
    use crate::spread::{Apart, Nowhere};
    use oleaph_shares::Room;

    fn placed(held: i64) -> Placed {
        Placed::new(3, Row::of([(Slot::FIRST, Value::Int64(held))]))
    }

    fn owing(held: i64) -> Placed {
        let owes = GlobalVertexId::from_bits(7);
        Placed {
            owes,
            ..placed(held)
        }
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
        assert_eq!(carried.into_rows(), waits);
    }

    #[test]
    fn rows_that_find_no_room_are_handed_back_for_whoever_sees_all() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let long = Placed::new(
            0,
            Row::of([(Slot::FIRST, Value::from("x".repeat(200_000)))]),
        );
        let over = Placed {
            step: 1,
            ..long.clone()
        };
        let owing = Placed {
            owes: GlobalVertexId::from_bits(7),
            ..over.clone()
        };
        let steps = [Step::Filter(Vec::new())];
        let came = |most| {
            let run = Run::new(&nowhere, Layouts::default()).in_room(&Room::for_most(most));
            let rows = vec![long.clone(), over.clone(), owing.clone()];
            let Ok(carried) = advance(run, &steps, rows).now_or_never().unwrap();
            carried.into_rows()
        };
        let back = [
            (Standing::Done, over.clone()),
            (Standing::Whole, long.clone()),
            (Standing::Left, owing.clone()),
        ];
        assert_eq!(came(400_000), back);
        let waits = Standing::Wanting(owing.owes.unwrap().vgp());
        let there = [
            (Standing::Done, over.clone()),
            (Standing::Done, over.clone()),
            (waits, owing.clone()),
        ];
        assert_eq!(came(2_000_000), there);
    }

    #[test]
    fn rows_that_are_gone_do_not_count_for_long() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let long = Placed::new(
            0,
            Row::of([(Slot::FIRST, Value::from("x".repeat(200_000)))]),
        );
        // Each makes a row as long as it is, of which one alone is held then.
        let steps = [const { Step::Filter(Vec::new()) }; 20];
        let run = Run::new(&nowhere, Layouts::default()).in_room(&Room::for_most(900_000));
        let Ok(carried) = advance(run, &steps, vec![long]).now_or_never().unwrap();
        let rows = carried.into_rows();
        let came: Vec<_> = rows.iter().map(|(waits, row)| (*waits, row.step)).collect();
        assert_eq!(came, [(Standing::Done, 20)]);
    }

    #[test]
    fn rows_are_handed_back_unless_a_good_part_of_them_is_gone() {
        let nowhere = Nowhere::<Infallible>(PhantomData);
        let long = Row::of([(Slot::FIRST, Value::from("x".repeat(200_000)))]);
        let steps = [const { Step::Filter(Vec::new()) }; 9];
        // There is room for them, and not for one more. When the first took a step, a
        // quarter of what there was is gone.
        let run = Run::new(&nowhere, Layouts::default()).in_room(&Room::for_most(700_000));
        // At steps of their own, they take these one by one.
        let three = [0, 3, 6].map(|step| Placed::new(step, long.clone()));
        let Ok(carried) = advance(run, &steps, three.into()).now_or_never().unwrap();
        let rows = carried.into_rows();
        let came = rows.iter().map(|(waits, row)| (*waits, row.step));
        let back = [1, 3, 6].map(|step| (Standing::Whole, step));
        assert_eq!(came.collect::<Vec<_>>(), back);
    }

    #[test]
    fn where_rows_came_to_is_told_with_the_mark_met_on_the_way() {
        let mark = Mark::decode(Some(&3_u64.to_le_bytes())).unwrap();
        let going = Going {
            unmarked: None,
            indexes: Some(mark),
            seen: None,
            trail: Trail {
                given: crate::plan::given::Given::default(),
                layouts: Layouts::default(),
                steps: Vec::new(),
                returned: BTreeSet::new(),
                details: None,
                afar: Arc::default(),
                briefing: Briefing::default(),
                way: Way::new(Vec::new(), Unmoved::Torn),
                room: Room::default(),
            },
            read: 0,
        };
        let going = going.in_room(Room::for_most(1 << 20));
        assert!(going.trail.room.take(1 << 21).is_err(), "it has no more");
        assert_eq!(going.finish().indexes(), Some(mark));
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
        assert_eq!(carried.into_rows(), done);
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
            carried.into_rows().first().map(|(standing, _)| *standing)
        };
        assert_eq!(standing(1 << 20), Some(Standing::Done));
        assert_eq!(standing((1 << 20) + 1), Some(Standing::Left));
    }
}
