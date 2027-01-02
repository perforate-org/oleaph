//! Carrying out a plan: its rows go through its steps, all of them through
//! one before any goes through the next.
//!
//! The caller reads the graph itself, a read or more for each hop.
//! It is the plainest way to a right answer, and so what a faster one is
//! held against.

pub(crate) mod batch;
mod branch;
pub(crate) mod change;
pub(crate) mod eval;
pub(crate) mod facts;
pub(crate) mod fault;
pub(crate) mod graph;
pub(crate) mod group;
mod lookup;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use leaph_gql::Value;
use leaph_gql::ast::SetOp;
use leaph_gql_planner::plan::PathEnds;
use oleaph_graph::{GlobalVertexId, Refusal};

use self::branch::Marked;
use self::eval::Sight;
use self::eval::known::{Known, kept};
use self::eval::turning::Toil;
use self::facts::Facts;
use self::facts::afar::{Afar, Side};
use self::facts::changed::Changes;
use self::fault::{Bounding, Fault};
use self::group::wanted::{self, Wanted, last};
use self::lookup::paged::Ahead;
use self::lookup::{closest, near, nearest, paged, parted, scored, walk, worded};
use crate::catalog::Catalog;
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::catalog::system::Lore;
use crate::catalog::table::view::reactions::Reactions;
use crate::plan::access::ranked::first_of;
use crate::plan::change::{Drawing, Merge};
use crate::plan::expr::{Expr, Fold, Order};
use crate::plan::given::Given;
use crate::plan::looking::{self, Lookup};
use crate::plan::{
    Around, Aside, Beside, Branch, Fixpoint, Grown, Hop, Landing, Leading, Listed, Repeats, Sets,
    Slot, Step, Unmatched, Unnested,
};
use crate::row::element::{Element, Walk};
use crate::row::{Held, Row};
use crate::run::change::reckon::Reckoner;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::facts::gathered::{Excess, Gathered, MOST_ROWS, is_within_bounds};
use crate::run::graph::Graph;
use crate::run::group::joined::Joined;
use crate::run::group::{Alike, Groups, Seen};
use oleaph_shares::{Full, Lease, Room};

/// The most rows for which a query within another is asked at once.
const MOST_AROUND: usize = 4096;

/// The columns of `found`, one of the first rows of `fixpoint`, where the later ones have them.
fn opening(fixpoint: &Fixpoint, found: &Row) -> Row {
    let columns = fixpoint.columns.iter();
    Row::of(columns.map(|(_, [from, to])| (*to, found.held(*from).clone())))
}

/// Rows for which something is done, several at once.
struct Several<'r> {
    left: &'r [Row],
    most: usize,
}

impl<'r> Several<'r> {
    /// `rows`, `most` at once.
    const fn of(rows: &'r [Row], most: usize) -> Self {
        Self { left: rows, most }
    }

    /// The next ones; `None` once it is done for all.
    fn now(&self) -> Option<&'r [Row]> {
        let now = self.left.chunks(self.most.max(1));
        now.into_iter().next()
    }

    /// What was `made` for the next ones; `None` if that was too much, and it is to be done for
    /// fewer of them, which come to less.
    fn went<T, E>(&mut self, made: Result<T, Broken<E>>) -> Result<Option<T>, Broken<E>> {
        let now = self.most.min(self.left.len());
        match made {
            Err(broken @ (Broken::TooMany | Broken::Fault(Fault::Crowded))) => {
                let fewer = NonZeroUsize::new(now.div_euclid(2));
                self.most = fewer.ok_or(broken)?.get();
                Ok(None)
            }
            made => {
                self.left = self.left.get(now..).unwrap_or_default();
                made.map(Some)
            }
        }
    }
}

/// What `make` makes, in a place of its own.
///
/// What it took to make it is off the stack before it runs. Futures lie within
/// one another, and without optimisation each would keep there what it takes to
/// make any of those within.
pub fn apart<F>(make: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(make())
}

/// Why a query could not be carried out.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Broken<E> {
    /// Why the graph could not be read.
    #[error(transparent)]
    Unread(E),
    /// Why the graph read nothing of a vertex.
    #[error("the graph refused: {0}")]
    Graph(#[source] Refusal),
    /// What something was computed of does not have it.
    #[error(transparent)]
    Fault(#[from] Fault),
    /// An edge with properties does not carry the number they go by.
    #[error("an edge with properties has no number")]
    Unnumbered,
    /// What a node keeps beside it is no record.
    #[error("a record does not decode: {0}")]
    Record(#[from] oleaph_data::Malformed),
    /// It came to more rows than one query may hold.
    #[error("more than {MOST_ROWS} rows at once")]
    TooMany,
    /// What it read is still not known, so it would read it for good.
    #[error("what was read of the graph was lost")]
    Lost,
    /// It asks for something random where there is nothing of the kind.
    #[error("nothing random is to be had here")]
    Certain,
    /// It takes more than it was to.
    #[error("it takes too much")]
    TooMuch,
    /// It has others told of something where nobody can listen.
    #[error("nobody can be notified from here")]
    Unheard,
}

impl<E> From<Refusal> for Broken<E> {
    fn from(refusal: Refusal) -> Self {
        if refusal == Refusal::TooMuch {
            // More than is read at once is more than there is room for.
            Self::Fault(Fault::Crowded)
        } else {
            Self::Graph(refusal)
        }
    }
}

impl<E> From<Full> for Broken<E> {
    fn from(full: Full) -> Self {
        Self::Fault(full.into())
    }
}

impl<E> From<Excess> for Broken<E> {
    fn from(excess: Excess) -> Self {
        match excess {
            Excess::TooMany => Self::TooMany,
            Excess::Crowded => Self::Fault(Fault::Crowded),
        }
    }
}

/// `rows`, or what is to become them, unless they are too many.
pub(crate) fn within_bounds<T, E>(rows: Vec<T>) -> Result<Vec<T>, Broken<E>> {
    if is_within_bounds(rows.len()) {
        Ok(rows)
    } else {
        Err(Broken::TooMany)
    }
}

/// How the lists of steps within a step are carried out.
pub(crate) trait Within<G: Graph>: Sync {
    /// What the rows `began` come to after `steps`, which are the list `nth`
    /// within the step at hand.
    fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        nth: u32,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>>;
}

/// As those around them: all of the graph is read from here.
struct Here;

impl<G: Graph> Within<G> for Here {
    fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        _nth: u32,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        run.steps(steps, began)
    }
}

/// One query as it runs.
#[derive(Debug)]
pub(crate) struct Run<'run, G> {
    known: Known<'run, G>,
}

impl<'run, G: Graph> Run<'run, G> {
    /// A query of `graph` that has read nothing. Edges have their properties
    /// with them as `layouts` say.
    pub(crate) fn new(graph: &'run G, layouts: Layouts) -> Self {
        Self {
            known: Known::new(graph, layouts),
        }
    }

    /// It, for a query whose parameters have the values `given`.
    pub(crate) fn given(self, given: Given) -> Self {
        let (graph, _) = self.known.parts();
        let facts = self.known.into_facts().for_given(given);
        Self::resumed(graph, facts)
    }

    /// It, which takes its memory of `room`.
    pub(crate) fn in_room(self, room: &Room) -> Self {
        let (graph, _) = self.known.parts();
        Self::resumed(graph, self.known.into_facts().in_room(room))
    }

    /// It, where other parts of the graph told what is known `afar`.
    pub(crate) fn hearing(self, afar: Arc<Afar>) -> Self {
        let (graph, _) = self.known.parts();
        Self::resumed(graph, self.known.into_facts().with_afar(afar))
    }

    /// Where the edges of each of `sides` lead, of those that few are for the
    /// rows that want to know it, so many as it says beside each: ascending.
    pub(crate) async fn ends(
        &self,
        sides: &BTreeMap<Side, usize>,
    ) -> Result<Vec<(Side, Vec<GlobalVertexId>)>, Broken<G::Error>> {
        lookup::ends(self.known.parts(), sides).await
    }

    /// A query of `graph`, which is the system's tables, of which `lore` can
    /// tell more.
    pub(crate) fn of_system(graph: &'run G, lore: Arc<dyn Lore>) -> Self {
        Self {
            known: Known::with(graph, Facts::of_system(lore)),
        }
    }

    /// One of `part`, a part of the same graph, that has read nothing.
    pub(crate) fn apart<'part, P: Graph>(&self, part: &'part P) -> Run<'part, P> {
        Run {
            known: Known::with(part, self.known.facts().apart()),
        }
    }

    /// One that is to change `graph`, and to keep the entries of the indexes
    /// in `catalog` and keep to its tables as it does, whose triggers do what `reactions` say.
    pub(crate) fn changing(graph: &'run G, catalog: &Catalog, reactions: Arc<Reactions>) -> Self {
        Self::resumed(graph, Facts::keeping(catalog).reacting(reactions))
    }

    /// One of `graph` that goes on from `facts`.
    pub(crate) const fn resumed(graph: &'run G, facts: Facts) -> Self {
        Self {
            known: Known::with(graph, facts),
        }
    }

    /// What is known and was changed.
    pub(crate) fn into_facts(self) -> Facts {
        self.known.into_facts()
    }

    /// The graph that it reads, and what is known of it and was changed.
    pub(crate) fn into_parts(self) -> (&'run G, Facts) {
        (self.graph(), self.into_facts())
    }

    /// Nothing, unless what was changed since the last time does not keep to
    /// the tables: edges go that are to go with an end that left its own, and
    /// what names rows that changed follows.
    pub(crate) async fn conform(&mut self) -> Result<(), Broken<G::Error>> {
        self.known.facts_mut().move_on();
        Box::pin(change::refer::follow(&mut self.known)).await
    }

    /// What it has changed, now that all is over.
    pub(crate) async fn conclude(mut self) -> Result<Changes, Broken<G::Error>> {
        change::refer::conclude(&mut self.known).await?;
        Ok(self.known.facts().changes(&Reckoner::default())?)
    }

    /// It, where another of the same graph that knows nothing is in its place.
    pub(crate) fn taken(&mut self) -> Self {
        let nothing = Self::resumed(self.graph(), Facts::default());
        mem::replace(self, nothing)
    }

    /// The graph that it reads.
    pub(crate) const fn graph(&self) -> &'run G {
        self.known.parts().0
    }

    /// The graph as it knows it.
    pub(crate) const fn known(&mut self) -> &mut Known<'run, G> {
        &mut self.known
    }

    /// The newest mark of the graph that it met, if any.
    pub(crate) const fn mark(&self) -> Option<Mark> {
        self.known.facts().mark()
    }

    /// Those of `vertices` that are there.
    pub(crate) async fn there(
        &mut self,
        vertices: &BTreeSet<GlobalVertexId>,
    ) -> Result<BTreeSet<GlobalVertexId>, Broken<G::Error>> {
        let there = self.known.settle(|sight| {
            let there = vertices.iter().filter(|vertex| sight.has(**vertex));
            Ok(there.copied().collect())
        });
        there.await
    }

    /// What `rows` come to after `steps`.
    pub(crate) fn steps<'a>(
        &'a mut self,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        Box::pin(async move {
            let mut rows = Cow::Borrowed(began.as_slice());
            let mut ahead = steps;
            let _began = self.take(Weigh::weigh_all(&began))?;
            let mut lease = self.lease();
            while let [_, after @ ..] = ahead {
                rows = Cow::Owned(self.within(ahead, rows, &began).await?);
                lease.hold(Weigh::weigh_all(rows.iter()))?;
                ahead = after;
            }
            Ok(rows.into_owned())
        })
    }

    /// What `rows` come to after `step`, which takes each by itself: the same
    /// as alone, but for the order, as long as none of them fails.
    pub(crate) async fn together(
        &mut self,
        step: &Step,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        self.within(std::slice::from_ref(step), Cow::Borrowed(rows), &[])
            .await
    }

    /// As [`Self::step`], all of the graph read from here, unless it is too
    /// many rows.
    async fn within(
        &mut self,
        ahead: &[Step],
        rows: Cow<'_, [Row]>,
        began: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let rows = within_bounds(self.step(ahead, rows, began, &Here).await?)?;
        self.settled()?;
        Ok(rows)
    }

    /// Nothing yet, of the memory for the query.
    pub(crate) fn lease(&self) -> Lease {
        self.known.facts().lease()
    }

    /// So many `bytes` of that memory.
    pub(crate) fn take(&self, bytes: usize) -> Result<Lease, Full> {
        self.known.facts().take(bytes)
    }

    /// No rows yet, which take of that memory.
    pub(crate) fn gather<T: Weigh>(&self) -> Gathered<T> {
        self.known.facts().gather()
    }

    /// Nothing, unless what it knows and changed takes more than there is room for.
    pub(crate) fn settled(&mut self) -> Result<(), Full> {
        self.known.facts_mut().settled()
    }

    /// What `rows` come to after the first of `ahead`, the steps that are left
    /// of several that began with the rows `began`, those inside it carried
    /// out by `within`.
    pub(crate) async fn step(
        &mut self,
        ahead: &[Step],
        rows: Cow<'_, [Row]>,
        began: &[Row],
        within: &impl Within<G>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let [step, after @ ..] = ahead else {
            return Ok(rows.into_owned());
        };
        match step {
            Step::Scan(slot, listed) => apart(|| self.scan(*slot, *listed, &rows)).await,
            Step::Census(listed, times) => apart(|| self.census(*times, *listed, &rows)).await,
            Step::Seek(slot, ids) => apart(|| self.seek(*slot, ids, rows.into_owned())).await,
            Step::Lookup(slot, label, lookup, untold) => {
                let (of, by) = ((*slot, *label), (lookup, *untold));
                apart(|| lookup::lookup(&mut self.known, of, by, &rows)).await
            }
            Step::Along(hop, lookup) => apart(|| self.along(hop, lookup, &rows)).await,
            Step::Hop(hop) => apart(|| walk::hop(&mut self.known, hop, &rows)).await,
            Step::Search(search) => apart(|| parted::search(&mut self.known, search, &rows)).await,
            Step::Near(hop, lookup) => {
                apart(|| near::near(&mut self.known, hop, lookup, &rows)).await
            }
            Step::Tally(hop, times) => {
                apart(|| walk::tally(&mut self.known, (hop, *times), &rows)).await
            }
            Step::Page(hop, lookup, paging) => {
                apart(|| paged::paged(&mut self.known, hop, (lookup, paging), &rows)).await
            }
            Step::Leading(leading) => {
                apart(|| self.leading(within, leading, rows.into_owned())).await
            }
            Step::Filter(conditions) => apart(|| self.known.filter(conditions, rows)).await,
            Step::Let(slot, value) => apart(|| self.put(*slot, value, rows)).await,
            Step::Score(score) => apart(|| scored::score(&mut self.known, score, rows)).await,
            Step::Worded(texts) => apart(|| worded::worded(&mut self.known, texts, &rows)).await,
            Step::Nearest(asked) => apart(|| nearest::nearest(&mut self.known, asked, &rows)).await,
            Step::Closest(asked) => apart(|| closest::closest(&mut self.known, asked, &rows)).await,
            Step::Unnest {
                entry,
                list,
                number,
                unnested,
            } => {
                let lists = apart(|| self.each_value(list, &rows)).await?;
                let rows = left_behind(*unnested, rows);
                unnest(self.gather(), (*entry, *number), &rows, &lists)
            }
            Step::DistinctEdges(slots) => Ok(trails(rows, slots)),
            Step::DistinctNodes(start, edges, ends) => Ok(apart_nodes(rows, *start, edges, *ends)),
            Step::Optional(branch) => apart(|| self.optional(within, branch, rows)).await,
            Step::Pair { left, right, fills } => {
                apart(|| self.pair(within, (left, right), fills, &rows)).await
            }
            Step::Each {
                steps,
                fills,
                unmatched,
            } => {
                let beside = |row, found: &[Row]| branch::beside(row, found, fills, *unmatched);
                apart(|| self.each(within, steps, rows.into_owned(), beside)).await
            }
            Step::Beside(beside) => apart(|| self.beside(within, beside, rows.into_owned())).await,
            Step::Fixpoint(fixpoint) => {
                apart(|| self.fixpoint(within, fixpoint, rows.into_owned())).await
            }
            Step::Fold {
                by,
                sets,
                folds,
                times,
            } => {
                let folded = apart(|| self.fold((by, sets), folds, *times, &rows)).await?;
                Ok(of_any((began, &rows), folded, step))
            }
            Step::Window(window) => {
                apart(|| group::window::window(&mut self.known, window, &rows)).await
            }
            Step::Alike { of, times } => Ok(Alike::all(of, *times, &rows)),
            Step::Project(columns, repeats) => {
                apart(|| self.project(columns, *repeats, &rows)).await
            }
            Step::Sort(keys) => apart(|| self.sort(keys, first_of(after), rows.into_owned())).await,
            Step::Draw(slot, of) => apart(|| self.draw(*slot, of, rows)).await,
            Step::Aside(aside) => apart(|| self.aside(within, aside, rows.into_owned())).await,
            Step::Current => {
                self.known.facts_mut().catch_up();
                Ok(rows.into_owned())
            }
            Step::Change(change, left) => {
                self.known.facts_mut().catch_up();
                apart(|| change::change(&mut self.known, (change, *left), rows.into_owned())).await
            }
            Step::Merge(pattern, merge) => {
                apart(|| self.merge(within, (pattern, merge), rows.into_owned())).await
            }
            Step::Slice { skip, most } => {
                apart(|| self.slice([skip, most], rows.into_owned())).await
            }
            Step::Combine { how, with, columns } => {
                let others = within.steps(self, 0, with, began.to_vec()).await?;
                Ok(combined(*how, columns, rows.into_owned(), &others))
            }
        }
    }

    /// The changes of `merge` for what its pattern finds for `rows`, and for
    /// those of them that it finds nothing for.
    async fn merge(
        &mut self,
        within: &impl Within<G>,
        (pattern, merge): (&Branch, &Merge),
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        self.known.facts_mut().catch_up();
        let found = self.branch(within, 0, pattern, &rows).await?;
        let (matched, unmatched) = found.apart(rows);
        change::merge(&mut self.known, merge, matched, unmatched).await
    }

    /// As many of `rows` as `most` says after as many as `skip` says.
    async fn slice(
        &mut self,
        [skip, most]: [&Option<Expr>; 2],
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let skip = self
            .number(Bounding::Offset, skip.as_ref())
            .await?
            .unwrap_or(0);
        let most = self
            .number(Bounding::Limit, most.as_ref())
            .await?
            .unwrap_or(usize::MAX);
        Ok(rows.into_iter().skip(skip).take(most).collect())
    }

    /// `rows` with what `value` comes to for each at `slot`.
    async fn put(
        &mut self,
        slot: Slot,
        value: &Expr,
        rows: Cow<'_, [Row]>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let values = self.each_value(value, &rows).await?;
        Ok(putting(slot, values, rows))
    }

    /// `rows` with what is drawn of `of` for each at `slot`.
    async fn draw(
        &mut self,
        slot: Slot,
        of: &Drawing,
        rows: Cow<'_, [Row]>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let values = change::draw::drawn(&mut self.known, of, &rows).await?;
        Ok(putting(slot, values, rows))
    }

    /// What `branch` finds for `rows`, and those for which it finds nothing.
    async fn optional(
        &mut self,
        within: &impl Within<G>,
        branch: &Branch,
        rows: Cow<'_, [Row]>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let found = self.branch(within, 0, branch, &rows).await?;
        Ok(found.or_unmatched(rows.into_owned()))
    }

    /// What the branches `left` and `right` find for `rows`, side by side.
    async fn pair(
        &mut self,
        within: &impl Within<G>,
        (left, right): (&Branch, &Branch),
        fills: &[Slot],
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let found = self.branch(within, 0, left, rows).await?;
        let others = self.branch(within, 1, right, rows).await?;
        Ok(found.pair(self.gather(), &others, fills)?)
    }

    /// What `branch`, the list `nth` within its step, finds for `rows`.
    async fn branch(
        &mut self,
        within: &impl Within<G>,
        nth: u32,
        branch: &Branch,
        rows: &[Row],
    ) -> Result<Marked, Broken<G::Error>> {
        let marked = branch::mark(branch.mark, rows);
        let found = within.steps(self, nth, &branch.steps, marked).await?;
        Ok(Marked::new(branch.mark, found))
    }

    /// What `folds` make of each group of `rows`, as [`group::fold`] does.
    async fn fold(
        &mut self,
        (by, sets): (&[Expr], &Option<Sets>),
        folds: &[(Slot, Fold)],
        times: Slot,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        if !is_within_bounds(group::held((folds, sets), times, rows)?) {
            return Err(Broken::TooMany);
        }
        self.known
            .settle(|sight| group::fold(sight, (by, sets), folds, times, rows))
            .await
    }

    /// Each of `rows` with what `beside` finds that is joined to it. Nothing is looked
    /// for if there are none.
    async fn beside(
        &mut self,
        within: &impl Within<G>,
        beside: &Beside,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let Around::Marked(slot) = beside.around else {
            let began = vec![Row::default()];
            return self.beside_all(within, beside, (rows, began)).await;
        };
        let mut out = self.gather();
        let mut ahead = Several::of(&rows, MOST_AROUND);
        while let Some(now) = ahead.now() {
            let marked = branch::mark(slot, now);
            let made = self.beside_all(within, beside, (marked.clone(), marked));
            if let Some(made) = ahead.went(made.await)? {
                out.add(made)?;
            }
        }
        Ok(out.done())
    }

    /// Each of `rows` with what `beside` finds of the rows `began` that is joined to it.
    /// Nothing is looked for if there are none.
    async fn beside_all(
        &mut self,
        within: &impl Within<G>,
        beside: &Beside,
        (rows, began): (Vec<Row>, Vec<Row>),
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        if rows.is_empty() {
            return Ok(rows);
        }
        let found = within.steps(self, 0, &beside.steps, began).await?;
        let joined = Joined::of(beside, rows, &found)?;
        if beside.then.is_empty() {
            return Ok(joined.all(self.gather(), beside)?);
        }
        let mut others = joined.others();
        for alike in others.values_mut() {
            let these = mem::take(alike);
            *alike = within.steps(self, 1, &beside.then, these).await?;
        }
        Ok(joined.to(&others).all(self.gather(), beside)?)
    }

    /// What `beside` makes of each of `rows` and what `steps` finds for it
    /// alone.
    async fn each(
        &mut self,
        within: &impl Within<G>,
        steps: &[Step],
        rows: Vec<Row>,
        beside: impl Fn(Row, &[Row]) -> Vec<Row> + Send + Sync,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let mut out = self.gather();
        for row in rows {
            let found = within.steps(self, 0, steps, vec![row.clone()]).await?;
            out.add(beside(row, &found))?;
        }
        Ok(out.done())
    }

    /// Each of `rows` with each row that `fixpoint` makes of it: of the ones
    /// it found last, until it finds no more.
    async fn fixpoint(
        &mut self,
        within: &impl Within<G>,
        fixpoint: &Fixpoint,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let slots: Vec<_> = fixpoint
            .columns
            .iter()
            .map(|(_, [_, slot])| *slot)
            .collect();
        let mut out = self.gather();
        if let Grown::Last(mark) = fixpoint.kept {
            return self.last(within, (fixpoint, mark), (&slots, &rows)).await;
        }
        for row in rows {
            out.add(self.grown(within, fixpoint, (&slots, &row)).await?)?;
        }
        Ok(out.done())
    }

    /// `rows`, each with what the change `aside` came to, which was made once
    /// for it.
    async fn aside(
        &mut self,
        within: &impl Within<G>,
        aside: &Aside,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let mut out = self.gather();
        for mut row in rows {
            self.known.facts_mut().look_back();
            let found = within.steps(self, 0, &aside.steps, vec![row.clone()]);
            let found = found.await?;
            let columns = aside.columns.iter().map(|(name, slot)| (name, *slot));
            row.put(aside.rows, branch::listed(&columns, &found));
            out.push(row)?;
        }
        self.known.facts_mut().look_back();
        Ok(out.done())
    }

    /// `row` with each row that `fixpoint` makes of it, whose columns lie in
    /// `slots`.
    async fn grown(
        &mut self,
        within: &impl Within<G>,
        fixpoint: &Fixpoint,
        (slots, row): (&[Slot], &Row),
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let mut seen = Seen::default();
        let mut kept = |found| match fixpoint.kept {
            Grown::Every | Grown::Last(_) => found,
            Grown::Distinct => seen.only_new(slots, found),
        };
        let first = within.steps(self, 0, &fixpoint.first, vec![row.clone()]);
        let first = first.await?;
        let mut newest = kept(first.iter().map(|found| opening(fixpoint, found)).collect());
        let mut out = self.gather();
        loop {
            if newest.is_empty() {
                return Ok(out.done());
            }
            let columns = fixpoint.columns.iter();
            let columns = columns.map(|(name, [_, slot])| (name, *slot));
            let list = branch::listed(&columns, &newest);
            out.add(newest.iter().map(|found| branch::filled(row, slots, found)))?;
            let began = vec![row.with([(fixpoint.newest, list)])];
            newest = kept(within.steps(self, 1, &fixpoint.step, began).await?);
        }
    }

    /// `rows`, each with the last of those that `fixpoint` makes of it, whose columns lie in
    /// `slots`.
    async fn last(
        &mut self,
        within: &impl Within<G>,
        (fixpoint, mark): (&Fixpoint, Option<Slot>),
        (slots, rows): (&[Slot], &[Row]),
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let mut out = self.gather();
        let mut ahead = Several::of(rows, mark.map_or(1, |_| MOST_AROUND));
        while let Some(now) = ahead.now() {
            let made = self.turned(within, (fixpoint, mark), (slots, now));
            if let Some(made) = ahead.went(made.await)? {
                out.add(made)?;
            }
        }
        Ok(out.done())
    }

    /// The same for as many `rows` as are not too many at once. The steps are for all of them at once, each told by its place among them in `mark`;
    /// without one there is one row.
    async fn turned(
        &mut self,
        within: &impl Within<G>,
        (fixpoint, mark): (&Fixpoint, Option<Slot>),
        (slots, rows): (&[Slot], &[Row]),
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let began = mark.map_or_else(|| rows.to_vec(), |mark| branch::mark(mark, rows));
        let first = within.steps(self, 0, &fixpoint.first, began.clone());
        let first = branch::each(mark, first.await?, rows.len());
        let first = first.into_iter().map(|found| {
            let opened = found.iter().map(|one| opening(fixpoint, one));
            opened.collect::<Vec<_>>()
        });
        let mut last: Vec<_> = first.collect();
        let mut going: Vec<_> = (0..rows.len()).collect();
        let toil = Toil::default();
        let mut taken = self.lease();
        loop {
            let columns = fixpoint.columns.iter();
            let columns = columns.map(|(name, [_, slot])| (name, *slot));
            let newest = going.iter().filter_map(|at| {
                let (row, left) = (began.get(*at)?, last.get(*at)?);
                let listed = branch::listed(&columns, left);
                (!left.is_empty()).then(|| row.with([(fixpoint.newest, listed)]))
            });
            let newest: Vec<_> = newest.collect();
            taken.hold(Row::weigh_all(&newest))?;
            if newest.is_empty() {
                break;
            }
            toil.turn()?;
            let found = within.steps(self, 1, &fixpoint.step, newest).await?;
            let mut found = branch::each(mark, found, rows.len());
            going.retain(|at| {
                let more = found.get_mut(*at).filter(|made| !made.is_empty());
                let both = more.zip(last.get_mut(*at));
                both.map(|(new, old)| mem::swap(new, old)).is_some()
            });
        }
        let mut out = self.gather();
        for (row, left) in rows.iter().zip(&last) {
            out.add(left.iter().map(|found| branch::filled(row, slots, found)))?;
        }
        Ok(out.done())
    }

    /// The first few of what becomes of `rows` and those that come after them.
    async fn leading(
        &mut self,
        within: &impl Within<G>,
        leading: &Leading,
        mut rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let Leading { by, most, rest, .. } = leading;
        let mut first = Vec::new();
        loop {
            let ahead = Ahead::of(*rest, &mut rows);
            first.extend(within.steps(self, 1, &leading.steps, rows).await?);
            first = within_bounds(Wanted::First(*most, by).of(first))?;
            let ahead = ahead.before(by, last(*most, by, &first).as_deref());
            if ahead.is_empty() {
                return Ok(first);
            }
            rows = within.steps(self, 0, &leading.more, ahead).await?;
        }
    }

    /// What `expr` is for each of `rows`.
    async fn each_value(
        &mut self,
        expr: &Expr,
        rows: &[Row],
    ) -> Result<Vec<Value>, Broken<G::Error>> {
        self.known
            .settle(|sight| {
                let value = |row| Ok(sight.keeping(sight.eval(expr, row)?)?);
                rows.iter().map(value).collect()
            })
            .await
    }

    /// The vertices `listed`.
    pub(crate) async fn listed(
        &mut self,
        listed: Listed,
    ) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
        lookup::listed(&mut self.known, listed).await
    }

    /// A row for each vertex `listed`, for each of `rows`.
    async fn scan(
        &mut self,
        slot: Slot,
        listed: Listed,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let vertices = lookup::listed(&mut self.known, listed).await?;
        let mut found = self.gather();
        for row in rows {
            let vertices = vertices.iter();
            found.add(vertices.map(|vertex| row.with([(slot, Element::Node(*vertex))])))?;
        }
        Ok(found.done())
    }

    /// A row for each place that `hop` leads by an edge that `lookup` finds, or
    /// by any where an index does not tell.
    async fn along(
        &mut self,
        hop: &Hop,
        lookup: &Lookup,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let (mut found, others) = lookup::along(&mut self.known, hop, lookup, rows).await?;
        let others = self.scan(hop.from, Listed::Every, &others).await?;
        found.extend(walk::hop(&mut self.known, hop, &others).await?);
        Ok(found)
    }

    /// `rows`, each of which stands for as many more as there are vertices
    /// `listed`, with how many that is in `times`.
    async fn census(
        &mut self,
        times: Slot,
        listed: Listed,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        if rows.is_empty() || listed == Listed::None {
            return Ok(Vec::new());
        }
        let count = lookup::count(&mut self.known, listed.label()).await?;
        Ok(group::multiplied(
            times,
            rows.iter().map(|row| (row, count)),
        ))
    }

    /// A row for each vertex of one of `ids` for each of `rows`, with it.
    async fn seek(
        &mut self,
        slot: Slot,
        ids: &looking::Alike,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let found = self
            .known
            .settle(|sight| {
                let of = |row| {
                    let told = lookup::values(ids, |id| sight.eval(id, row))?;
                    let vertices = told.iter().map(|id| sight.vertex(id));
                    // One that is told twice is one.
                    vertices.collect::<Result<BTreeSet<_>, _>>()
                };
                rows.iter().map(of).collect::<Result<Vec<_>, _>>()
            })
            .await?;
        let mut all = Vec::new();
        for (row, vertices) in rows.iter().zip(found) {
            let vertices = vertices.into_iter().flatten();
            all.extend(vertices.map(|vertex| row.with([(slot, Element::Node(vertex))])));
            all = within_bounds(all)?;
        }
        Ok(all)
    }

    /// Rows of `columns` alone, for `rows`.
    async fn project(
        &mut self,
        columns: &[(Slot, Expr)],
        repeats: Repeats,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let projected = self
            .known
            .settle(|sight| {
                let projected = |row| Ok(sight.keeping(projected(sight, columns, row)?)?);
                let rows = rows.iter().map(projected);
                rows.collect::<Result<Vec<_>, Fault>>()
            })
            .await?;
        Ok(match repeats {
            Repeats::Kept => projected,
            Repeats::Dropped => {
                let slots: Vec<_> = columns.iter().map(|(slot, _)| *slot).collect();
                Groups::of(&slots, projected).firsts()
            }
        })
    }

    /// `rows` in the order of `keys`, those alike as they were: the first
    /// `most` of them, or all.
    async fn sort(
        &mut self,
        keys: &[(Expr, Order)],
        most: Option<usize>,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let values = self
            .known
            .settle(|sight| {
                let of = |row| -> Result<Vec<_>, Fault> {
                    let keys = keys.iter().map(|(key, _)| sight.eval(key, row));
                    let keys = keys.map(|key| Ok(sight.keeping(key?)?));
                    keys.collect()
                };
                rows.iter().map(of).collect::<Result<Vec<_>, _>>()
            })
            .await?;
        let orders: Vec<_> = keys.iter().map(|(_, order)| *order).collect();
        Ok(wanted::sorted(rows.into_iter().zip(values), &orders, most).map_err(Fault::from)?)
    }

    /// The number of rows that `expr` is, if it is there, for which `bounding` has it.
    pub(crate) async fn number(
        &mut self,
        bounding: Bounding,
        expr: Option<&Expr>,
    ) -> Result<Option<usize>, Broken<G::Error>> {
        let Some(expr) = expr else {
            return Ok(None);
        };
        let nothing = Row::default();
        let value = self
            .known
            .settle(|sight| sight.eval(expr, &nothing))
            .await?;
        Ok(Some(bounding.rows(&value)?))
    }
}

/// The row of `columns` alone, for `row`.
fn projected(sight: &Sight<'_>, columns: &[(Slot, Expr)], row: &Row) -> Result<Row, Fault> {
    let mut projected = Row::default();
    // The last place first, for the row to ask for its memory once.
    if let Some(last) = columns.iter().map(|(slot, _)| *slot).max() {
        projected.put(last, Value::Null);
    }
    for (slot, value) in columns {
        projected.put(*slot, sight.eval(value, row)?);
    }
    Ok(projected)
}

/// The entries of `value`, if it is a list.
const fn entries(value: &Value) -> Option<&[Value]> {
    if let Value::List(entries) = value {
        Some(entries.as_slice())
    } else {
        None
    }
}

/// `rows`, each with its own of `values` in `slot`.
fn putting(slot: Slot, values: Vec<Value>, rows: Cow<'_, [Row]>) -> Vec<Row> {
    let mut rows = rows.into_owned();
    for (row, value) in rows.iter_mut().zip(values) {
        row.put(slot, value);
    }
    rows
}

/// `rows` and `others` as one set, where `columns` says in which places each
/// has the same column.
fn combined(how: SetOp, columns: &[(Slot, Slot)], rows: Vec<Row>, others: &[Row]) -> Vec<Row> {
    let others = others.iter().map(|other| {
        let columns = columns.iter();
        Row::of(columns.map(|(here, there)| (*here, other.held(*there).clone())))
    });
    let slots: Vec<_> = columns.iter().map(|(here, _)| *here).collect();
    group::combine(how, &slots, rows, others.collect())
}

/// `rows` without the lists that `unnested` has them leave.
fn left_behind(unnested: Unnested, mut rows: Cow<'_, [Row]>) -> Cow<'_, [Row]> {
    if let Unnested::Spent(slot) = unnested {
        for row in rows.to_mut() {
            row.put(slot, Value::Null);
        }
    }
    rows
}

/// A row for each entry of the list of each of `rows`, in `out`.
fn unnest<E>(
    mut out: Gathered<Row>,
    (entry, number): (Slot, Option<(Slot, i64)>),
    rows: &[Row],
    lists: &[Value],
) -> Result<Vec<Row>, Broken<E>> {
    for (row, list) in rows.iter().zip(lists) {
        let entries = match entries(list) {
            Some(entries) => entries,
            None if *list == Value::Null => &[],
            None => return Err(Fault::NotAList.into()),
        };
        for (at, value) in (0_i64..).zip(entries) {
            let mut unnested = row.with([(entry, value.clone())]);
            if let Some((slot, first)) = number {
                unnested.put(slot, Value::Int64(at.saturating_add(first)));
            }
            out.push(unnested)?;
        }
    }
    Ok(out.done())
}

/// What the fold `step` made of `rows`: where there are none, `folded` is still of the
/// first row that they `began` as.
fn of_any((began, rows): (&[Row], &[Row]), folded: Vec<Row>, step: &Step) -> Vec<Row> {
    match began {
        [row, ..] if rows.is_empty() => {
            branch::beside(row.clone(), &folded, &step.places(), Unmatched::Dropped)
        }
        _ => folded,
    }
}

/// Those of `rows` that have no edge twice in `slots`.
fn trails(rows: Cow<'_, [Row]>, slots: &[Slot]) -> Vec<Row> {
    let are_trails = rows.iter().map(|row| is_trail(row, slots)).collect();
    kept(rows, are_trails)
}

/// Those of `rows` whose walk from `start` over `edges` comes to no vertex again,
/// but for its `ends` if they may meet.
fn apart_nodes(rows: Cow<'_, [Row]>, start: Slot, edges: &[Slot], ends: PathEnds) -> Vec<Row> {
    let are_kept = rows.iter().map(|row| {
        let walk = walk_of(row, start, edges);
        walk.is_some_and(|walk| are_apart(&walk, ends))
    });
    let are_kept = are_kept.collect();
    kept(rows, are_kept)
}

/// Whether `walk` comes to no vertex twice, but for its two ends as `ends` say.
fn are_apart(walk: &Walk, ends: PathEnds) -> bool {
    let is_round = ends == PathEnds::MayMeet && walk.vertices().next() == Some(walk.end());
    let mut met = BTreeSet::new();
    let mut vertices = walk.vertices().skip(usize::from(is_round));
    vertices.all(|vertex| met.insert(vertex))
}

/// Whether `row` may have what is `held` where `landing` says: it has that there, or
/// nothing yet.
fn is_met(row: &Row, landing: Landing, held: impl FnOnce() -> Held) -> bool {
    match landing {
        Landing::Fill(_) => true,
        Landing::Meet(slot) => *row.held(slot) == held(),
    }
}

/// The walk that `row` has from the vertex in `start` along the edges in `edges`;
/// `None` if one of them does not go on from there.
fn walk_of(row: &Row, start: Slot, edges: &[Slot]) -> Option<Walk> {
    let start = Walk::at(row.held(start).vertex()?);
    let mut edges = edges.iter().flat_map(|slot| row.held(*slot).elements());
    edges.try_fold(start, |walk, edge| {
        if let Element::Edge(edge) = edge {
            walk.then(*edge)
        } else {
            None
        }
    })
}

/// Whether no edge comes twice among those that `row` has in `slots`.
fn is_trail(row: &Row, slots: &[Slot]) -> bool {
    let mut taken = BTreeSet::new();
    let mut edges = slots.iter().flat_map(|slot| row.held(*slot).elements());
    edges.all(|edge| taken.insert(edge))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::{Broken, within_bounds};
    use crate::run::facts::gathered::MOST_ROWS;

    #[test]
    fn a_query_holds_so_many_rows_and_no_more() {
        let mut rows = within_bounds::<_, Infallible>(vec![(); MOST_ROWS]).unwrap();
        rows.push(());
        let bounded = within_bounds::<_, Infallible>(rows);
        assert!(matches!(bounded, Err(Broken::TooMany)));
    }
}
