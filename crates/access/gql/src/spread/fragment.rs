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
//! fragment = asked place count u32 (u16(vgp) step row)*
//! carried  = mark? count u32 ((1 u32(times) | 2 u16(vgp) | 3 | 4) step row)* details
//! step     = u32
//! mark?    = 0 | 1 u64
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::io;
use std::iter::repeat_n;
use std::num::NonZeroUsize;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Order, Reader};
use oleaph_graph::Vgp;

use crate::catalog::index::entry::Stretch;
use crate::catalog::mark;
use crate::parsed::Unfit;
use crate::plan::returned::before;
use crate::plan::{Slot, Step};
use crate::row::{Row, put_count};
use crate::run::graph::{Graph, Page};
use crate::run::group::Alike;
use crate::run::wanted::Wanted;
use crate::run::{Broken, Run, is_within_bounds};
use crate::spread::asked::Asked;
use crate::spread::details::Details;
use crate::spread::list::Place;

const DONE: u8 = 1;
const WANTING: u8 = 2;
const WHOLE: u8 = 3;
const LEFT: u8 = 4;

/// Why part of a graph has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Apart<E> {
    /// What is read lies in a partition that is not here.
    #[error("partition {} is not here", .0.get())]
    Elsewhere(Vgp),
    /// What is read lies in every partition.
    #[error("no part of a graph lists all its vertices")]
    Everywhere,
    /// It could not be read.
    #[error(transparent)]
    Unread(#[from] E),
}

/// A row and the step it is to take next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    pub step: u32,
    pub row: Row,
}

impl Placed {
    /// `row`, at `step`.
    pub(crate) const fn new(step: u32, row: Row) -> Self {
        Self { step, row }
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
            Some(step) if place.is_some_and(is_alike) => Self::new(step, self.row),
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
        self.row.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            step: reader.read()?,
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
        | Broken::Lost => Ok(Standing::Whole),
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

/// Whether rows on their way are all where a graph can take them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "either they are or some are not")]
pub enum Stage {
    /// They are.
    Over,
    /// Some may go on, where they stopped.
    Paused,
}

/// How many rows take a step together at most.
const MOST_TOGETHER: usize = 1 << 8;
/// How many rows of one step are as many as few that go on should make.
const MANY: usize = 1 << 10;

/// Rows on their way through the steps of a plan, one after another.
#[derive(Debug)]
struct Way {
    unmoved: Unmoved,
    /// Those that wait for the other rows, all at one step.
    done: Vec<Placed>,
    /// Those that wait for others that may be alike, by the step that makes
    /// them one.
    alike: BTreeMap<u32, Alike>,
    came: Vec<(Standing, Placed)>,
    /// The next row is the last. What becomes of one goes on before the
    /// rows after it, so few are held at once.
    ahead: Vec<Placed>,
    /// How many of those ahead, from the first, took no step yet.
    unseen: usize,
    /// How many may take the next step together: more while they get
    /// through it and make few rows, fewer when they do not.
    together: usize,
}

/// Rows that take a step together.
struct Batch {
    step: u32,
    rows: Vec<Row>,
    /// What to make of them, if they took none before.
    unmoved: Option<Unmoved>,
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
            ahead: rows,
            together: 1,
        }
    }

    /// Takes the rows through `steps` as far as `graph` leads, and pauses
    /// once it took `most` steps and made as many rows, both counted
    /// together.
    async fn go<E, G>(&mut self, graph: &G, steps: &[Step], mut most: usize) -> Result<Stage, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let mut run = Run::new(graph);
        while is_within_bounds(self.held()) {
            let Some(rest) = most.checked_sub(1) else {
                return Ok(Stage::Paused);
            };
            let Some(placed) = self.next() else {
                return Ok(Stage::Over);
            };
            let Some(step) = placed.next(steps) else {
                self.unseen = self.unseen.min(self.ahead.len());
                self.done(placed, steps);
                continue;
            };
            let batch = self.batch(placed, rest);
            most = most.saturating_sub(batch.rows.len());
            if let Step::Alike { of, times } = step {
                let alike = self.alike.entry(batch.step);
                let alike = alike.or_insert_with(|| Alike::new(of, *times));
                batch.rows.iter().for_each(|row| alike.add(row));
                continue;
            }
            let found = run.steps(std::slice::from_ref(step), batch.rows.clone());
            match found.await {
                Ok(found) => {
                    most = most.saturating_sub(found.len());
                    self.went(&batch, found);
                }
                Err(broken) => self.stopped(batch, standing(broken)?),
            }
        }
        Ok(Stage::Over)
    }

    /// `placed` and those after it that are at its step, `most` others at
    /// most, now none of those ahead.
    fn batch(&mut self, placed: Placed, most: usize) -> Batch {
        let is_new = self.ahead.len() < self.unseen;
        let step = placed.step;
        let mut rows = vec![placed.row];
        let others = self.together.saturating_sub(1).min(most);
        while rows.len() <= others
            && (self.ahead.len() <= self.unseen) == is_new
            && let Some(next) = self.ahead.pop_if(|next| next.step == step)
        {
            rows.push(next.row);
        }
        self.unseen = self.unseen.min(self.ahead.len());
        Batch {
            step,
            rows,
            unmoved: is_new.then_some(self.unmoved),
        }
    }

    /// Has `found`, which the rows of `batch` came to, go on next.
    fn went(&mut self, batch: &Batch, found: Vec<Row>) {
        let rows = batch.rows.len();
        self.together = if found.len() > MANY {
            rows.div_ceil(2)
        } else {
            rows.saturating_mul(2).min(MOST_TOGETHER)
        };
        let next = batch.step.saturating_add(1);
        let found = found.into_iter().rev();
        self.ahead.extend(found.map(|row| Placed::new(next, row)));
    }

    /// Has the rows of `batch` wait as `standing` says, if they are one: of
    /// several, it is not said which was stopped, so fewer go together.
    fn stopped(&mut self, batch: Batch, standing: Standing) {
        let Batch {
            step,
            rows,
            unmoved,
        } = batch;
        self.together = rows.len().div_ceil(2);
        let is_one = rows.len() == 1;
        let rows = rows.into_iter().map(|row| Placed::new(step, row));
        if is_one {
            let standing = if unmoved == Some(Unmoved::Torn) {
                Standing::Whole
            } else {
                standing
            };
            self.came.extend(rows.map(|placed| (standing, placed)));
        } else {
            self.ahead.extend(rows.rev());
            if unmoved.is_some() {
                self.unseen = self.ahead.len();
            }
        }
    }

    /// The row to go on with. Those that wait for others alike go on once
    /// no more can come: when none is ahead, and none waits so before them.
    fn next(&mut self) -> Option<Placed> {
        if self.ahead.is_empty()
            && let Some((step, alike)) = self.alike.pop_first()
        {
            let rows = alike.into_rows().into_iter().rev();
            let next = step.saturating_add(1);
            self.ahead.extend(rows.map(|row| Placed::new(next, row)));
        }
        self.ahead.pop()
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
    fn returned(&self, steps: &[Step], after: &BTreeSet<Slot>) -> Vec<&Value> {
        let mut places: BTreeMap<u32, BTreeSet<Slot>> = BTreeMap::new();
        let mut of = |placed: &'_ Placed| {
            let at = usize::try_from(placed.step).unwrap_or(usize::MAX);
            let steps = steps.get(at..).unwrap_or_default();
            let slots = places.entry(placed.step);
            slots
                .or_insert_with(|| before(steps, after.clone()))
                .clone()
        };
        let going = self.came.iter().map(|(_, placed)| placed);
        let rows = self.done.iter().chain(going.take(MOST_TOGETHER));
        rows.flat_map(|placed| of(placed).into_iter().map(|slot| placed.row.get(slot)))
            .collect()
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

/// Where `rows` come to in `steps`, as far as `graph` leads.
pub(crate) async fn advance<E, G>(
    graph: &G,
    steps: &[Step],
    rows: Vec<Placed>,
) -> Result<Carried, E>
where
    E: Error + Send,
    G: Graph<Error = Apart<E>>,
{
    let rows = rows.into_iter().map(|placed| placed.among(steps)).collect();
    let mut way = Way::new(rows, Unmoved::Sent);
    let _over = way.go(graph, steps, usize::MAX).await?;
    Ok(way.finish(steps))
}

/// How far some rows are that have steps ahead: how many are at each step.
///
/// One that any of them moved on from is another: the first step that a row
/// left has fewer, for only rows before it could have come to it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mark(BTreeMap<u32, usize>);

impl Mark {
    /// That of these rows and `placed`.
    fn and(mut self, placed: &Placed) -> Self {
        let there = self.0.entry(placed.step).or_default();
        *there = there.saturating_add(1);
        self
    }
}

/// Part of a query: some of the rows on their way through a list of its
/// steps, the steps before each, and the partition that each wants next.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    asked: Asked,
    list: Place,
    rows: Vec<(Vgp, Placed)>,
}

impl Fragment {
    /// The steps in `list` of the query `asked`, from `rows` on.
    pub(crate) const fn new(asked: Asked, list: Place, rows: Vec<(Vgp, Placed)>) -> Self {
        Self { asked, list, rows }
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
                let some = rows.by_ref().take(most.get()).collect();
                parts.push((part, Self::new(self.asked.clone(), self.list.clone(), some)));
            }
        }
        Ok(parts)
    }

    /// Sets its rows on their way.
    ///
    /// # Errors
    ///
    /// [`Unfit`] when its query cannot be asked.
    pub fn begin(self) -> Result<Going, Unfit> {
        let first = self.partitions().next();
        let mut plan = self.asked.lowered()?.plan;
        let columns = plan.columns.iter().map(|(_, slot)| *slot).collect();
        let returned = self.list.returned(&mut plan.steps, columns);
        let rows = self.rows.into_iter().map(|(_, placed)| placed).collect();
        Ok(Going {
            unmarked: first,
            indexes: None,
            steps: self.list.of(plan.steps),
            returned,
            details: None,
            way: Way::new(rows, Unmoved::Torn),
        })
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
        let list = Place::decode(&mut reader)?;
        let rows = (0..reader.read::<u32>()?)
            .map(|_| Ok((Vgp::new(reader.read()?), Placed::decode(&mut reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        reader.finish()?;
        Ok(Self { asked, list, rows })
    }
}

/// The rows of a [`Fragment`] on their way through a part of the graph.
#[derive(Debug)]
pub struct Going {
    /// A partition that is there, until its mark is read.
    unmarked: Option<Vgp>,
    /// What it says of the indexes.
    indexes: Option<mark::Mark>,
    steps: Vec<Step>,
    /// The places after them whose elements may be in the answer.
    returned: BTreeSet<Slot>,
    /// What it shows of the graph, once they all came as far as they can.
    details: Option<Details>,
    way: Way,
}

impl Going {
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
        let stage = self.way.go(graph, &self.steps, most).await?;
        if stage == Stage::Over && self.details.is_none() {
            self.way.choose(&self.steps);
            let returned = self.way.returned(&self.steps, &self.returned);
            self.details = Some(Details::of(graph, returned.into_iter()).await?);
        }
        Ok(stage)
    }

    /// Where the rows came to, those that may go on among them.
    #[must_use]
    pub fn finish(self) -> Carried {
        Carried {
            indexes: self.indexes,
            details: self.details.unwrap_or_default(),
            ..self.way.finish(&self.steps)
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
    let nothing = Page {
        partition,
        stretch: Stretch::default(),
        order: Order::Ascending,
        most: 0,
    };
    match graph.paged(&[nothing]).await {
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
mod tests {
    use std::convert::Infallible;
    use std::marker::PhantomData;

    use futures_util::FutureExt as _;
    use leaph_gql::Value;
    use oleaph_codec::DecodeError;
    use oleaph_graph::Vgp;

    use super::{Carried, Placed, Standing, advance};
    use crate::catalog::mark::Mark;
    use crate::plan::Slot;
    use crate::row::Row;
    use crate::spread::Nowhere;

    fn placed(held: i64) -> Placed {
        Placed::new(3, Row::of([(Slot::FIRST, Value::Int64(held))]))
    }

    fn carried(rows: Vec<(Standing, Placed)>) -> Carried {
        Carried {
            rows,
            ..Carried::default()
        }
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
    fn more_rows_than_a_query_may_have_stop() {
        let standing = |rows: usize| {
            let nowhere = Nowhere::<Infallible>(PhantomData);
            let rows = vec![placed(1); rows];
            let Ok(carried) = advance(&nowhere, &[], rows).now_or_never().unwrap();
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
