//! What a query does, step by step, with every name in it resolved: labels
//! and properties to their numbers, variables to their places in a row.
//!
//! A plan holds only steps this crate carries out, so one that exists can
//! be run. It borrows nothing and may cross threads.

pub(crate) mod access;
mod beside;
pub(crate) mod change;
pub(crate) mod column;
pub(crate) mod early;
pub(crate) mod expr;
pub(crate) mod given;
pub(crate) mod looking;
pub(crate) mod lower;
pub(crate) mod searched;
pub(crate) mod window;

use std::collections::BTreeSet;
use std::mem;
use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::ast::SetOp;
use leaph_gql_planner::plan::PathEnds;

use self::change::{Change, Drawing, Left, Merge};
use self::column::ResultColumn;
use self::expr::{Expr, Fold, Labels, Order};
use self::given::Given;
use self::looking::{Alike, Lookup, Reading};
use self::looking::{Candidates, Closest, Nearest};
use self::lower::Ending;
use self::searched::Search;
use self::window::Window;
use crate::catalog::index::IndexId;
use crate::catalog::name::Name;

/// The place of a variable in the rows of one query. No two variables of
/// the same rows share one, not even those of one name in two scopes; a
/// [`Step::Project`] makes new rows, which use the places again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Slot(usize);

impl Slot {
    /// The first.
    pub(crate) const FIRST: Self = Self(0);

    /// The place, from zero.
    pub(crate) const fn get(self) -> usize {
        self.0
    }

    /// The one after.
    pub(crate) const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// A whole query.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    /// What it does, in order, from one row of nothing.
    pub steps: Vec<Step>,
    /// What its rows come out as: each column's name and place.
    pub columns: Vec<(String, Slot)>,
    /// What its rows are for.
    pub ending: Ending,
}

impl Plan {
    /// The names of the indexes that it looks into.
    pub(crate) fn indexes(&self) -> BTreeSet<&Name> {
        let mut names = BTreeSet::new();
        for step in &self.steps {
            step.name_indexes(&mut names);
        }
        names
    }

    /// It, where every vertex that gets a label is to be there, as one that
    /// becomes a row of a table is in SQL.
    pub(crate) fn enlisting(mut self) -> Self {
        enlist(&mut self.steps);
        self
    }
}

/// A query of the system's tables, which can run once someone knows what is in
/// them. It reads no graph.
#[derive(Debug)]
pub struct SystemQuery {
    plan: Plan,
    columns: Vec<ResultColumn>,
    given: Given,
}

impl SystemQuery {
    /// The one that `plan` is, by the names of the system, whose answer has
    /// `columns`, for parameters that have the values `given`.
    pub(crate) const fn new(plan: Plan, columns: Vec<ResultColumn>, given: Given) -> Self {
        Self {
            plan,
            columns,
            given,
        }
    }

    /// The values of its parameters.
    pub(crate) const fn given(&self) -> &Given {
        &self.given
    }

    /// What it does.
    pub(crate) const fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The columns of its answer.
    pub(crate) fn columns(&self) -> &[ResultColumn] {
        &self.columns
    }
}

/// Has each change among `steps`, and beside them, see to it that the vertices
/// that get a label are there.
fn enlist(steps: &mut [Step]) {
    for step in steps {
        if let Step::Aside(aside) = step {
            enlist(&mut aside.steps);
        } else if let Step::Change(change, _) = step {
            change.enlist();
        }
    }
}

/// Which vertices a scan lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Listed {
    /// Every one.
    Every,
    /// Those with a label.
    With(NodeLabel),
    /// None: the graph has no such label.
    None,
}

impl Listed {
    /// The label that all of them have, if one is known.
    pub(crate) const fn label(self) -> Option<NodeLabel> {
        match self {
            Self::With(label) => Some(label),
            Self::Every | Self::None => None,
        }
    }
}

/// What a step does with the place of a variable it finds a value for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Landing {
    /// Fills it: the variable is new.
    Fill(Slot),
    /// Keeps the rows that hold the value there already.
    Meet(Slot),
}

impl Landing {
    /// The place, if it is new.
    pub(crate) const fn filled(self) -> Option<Slot> {
        match self {
            Self::Fill(slot) => Some(slot),
            Self::Meet(_) => None,
        }
    }

    /// The place, if something is there.
    pub(crate) const fn met(self) -> Option<Slot> {
        match self {
            Self::Meet(slot) => Some(slot),
            Self::Fill(_) => None,
        }
    }
}

/// Which way a hop takes edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Along {
    /// From where they leave to where they enter.
    Out,
    /// From where they enter to where they leave.
    In,
    /// Both ways, a loop once.
    Either,
    /// Not at all: it wants undirected edges, and the graph has none.
    Neither,
}

impl Along {
    /// The way to take the same edges from their other ends.
    pub(crate) const fn back(self) -> Self {
        match self {
            Self::Out => Self::In,
            Self::In => Self::Out,
            Self::Either | Self::Neither => self,
        }
    }

    /// The ways to take an edge between `ends`: the one that each sets out from
    /// and the one that it leads to. A loop is taken once.
    pub(crate) fn ways<V: Copy + PartialEq>(self, ends: (V, V)) -> impl Iterator<Item = (V, V)> {
        let (from, to) = ends;
        let ways = match self {
            Self::Out => [Some((from, to)), None],
            Self::In => [None, Some((to, from))],
            Self::Either => [Some((from, to)), (to != from).then_some((to, from))],
            Self::Neither => [None, None],
        };
        ways.into_iter().flatten()
    }
}

/// Which edges a hop takes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Taken {
    /// Those of a label.
    Of(EdgeLabel),
    /// Those whose label fits, wanting a look at every edge there.
    Fitting(Labels),
    /// None: the graph has no such label.
    None,
}

/// Whether something may come twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeats {
    /// It may.
    Kept,
    /// The second is dropped.
    Dropped,
}

impl From<bool> for Repeats {
    /// From whether a query says `DISTINCT`.
    fn from(is_distinct: bool) -> Self {
        if is_distinct {
            Self::Dropped
        } else {
            Self::Kept
        }
    }
}

/// How far a hop goes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reach {
    /// One edge.
    One,
    /// Any walk of so many edges.
    Many(Box<Walks>),
}

/// What a walk may not come to twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Once {
    /// It may come to anything again.
    Nothing,
    /// An edge.
    Edges,
    /// A vertex, but for its two ends as they say.
    Vertices(PathEnds),
}

/// Which walks a hop takes, of all from one vertex to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chosen {
    /// Every one.
    All,
    /// As many as this, none of them longer than one that it leaves out.
    Paths(usize),
    /// Those as long as one of the shortest, of as many lengths as this.
    Lengths(usize),
}

/// What makes one walk better than another.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Measure {
    /// That it has fewer edges.
    Length,
    /// That its edges cost less together.
    Cost(Price),
}

/// What an edge costs a walk that takes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Price {
    /// Where `cost` has the edge.
    pub edge: Slot,
    /// How much. No walk takes one for which that is NULL.
    pub cost: Expr,
}

/// What is asked of each edge of a walk.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asked {
    /// Where `conditions` have the vertex that the edge is taken from.
    pub near: Option<Slot>,
    /// Where they have the edge.
    pub edge: Slot,
    /// Where they have the vertex that it leads to.
    pub far: Option<Slot>,
    /// What is true of each. They read the rest of the row too.
    pub conditions: Vec<Expr>,
}

impl Asked {
    /// The places that only its conditions read.
    pub(crate) fn places(&self) -> impl Iterator<Item = Slot> {
        [self.near, Some(self.edge), self.far].into_iter().flatten()
    }

    /// Whether they are of the edge alone, whichever way a walk takes it.
    pub(crate) const fn is_of_edge(&self) -> bool {
        self.near.is_none() && self.far.is_none()
    }
}

/// What a row has of the edges of a walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told {
    /// The list of them.
    Each,
    /// The edge: there is one in every walk.
    One,
}

/// The walks a hop takes, and where a row keeps what is known of one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Walks {
    /// The fewest edges.
    pub least: usize,
    /// The most edges; `None` when only `once` or `chosen` ends them.
    pub most: Option<usize>,
    /// What a walk may not come to twice.
    pub once: Once,
    /// Which walks it takes.
    pub chosen: Chosen,
    /// By what it chooses them.
    pub measure: Measure,
    /// What it asks of each edge.
    pub asked: Vec<Asked>,
    /// What a row has of the edges.
    pub told: Told,
    /// The list of the vertices its edges set out from.
    pub near: Option<Slot>,
    /// The list of the vertices they come to.
    pub far: Option<Slot>,
    /// The walk itself.
    pub walk: Option<Slot>,
}

impl Reach {
    /// What it says of walks, if it takes some.
    pub(crate) fn walks(&self) -> Option<&Walks> {
        match self {
            Self::One => None,
            Self::Many(walks) => Some(walks),
        }
    }

    /// Has it take every walk that is neither too short nor too long: which it took,
    /// if it takes some.
    pub(crate) fn unchosen(&mut self) -> Option<Walks> {
        let Self::Many(walks) = self else {
            return None;
        };
        let all = Walks {
            once: Once::Nothing,
            chosen: Chosen::All,
            ..walks.as_ref().clone()
        };
        Some(mem::replace(walks, all))
    }
}

impl Walks {
    /// The places that only what it asks of an edge, and what that costs, read.
    pub(crate) fn own(&self) -> impl Iterator<Item = Slot> {
        let priced = match &self.measure {
            Measure::Length => None,
            Measure::Cost(price) => Some(price.edge),
        };
        self.asked.iter().flat_map(Asked::places).chain(priced)
    }

    /// Whether they are simply the shortest that there are, which can be looked
    /// for from both ends: such a one comes to nothing twice but where it began.
    pub(crate) const fn are_shortest(&self) -> bool {
        let is_by_length = matches!(self.measure, Measure::Length);
        self.are_first() && is_by_length && self.least <= 1 && self.asked.is_empty()
    }

    /// Whether only the best are chosen, one or all that are as good.
    pub(crate) const fn are_first(&self) -> bool {
        matches!(self.chosen, Chosen::Paths(1) | Chosen::Lengths(1))
    }

    /// Whether they are looked for from both ends.
    pub(crate) const fn are_from_both_ends(&self) -> bool {
        matches!(self.measure, Measure::Cost(_)) || self.are_shortest()
    }

    /// The places that it reads of a row for what it asks of an edge.
    pub(crate) fn reads(&self) -> BTreeSet<Slot> {
        let mut read = BTreeSet::new();
        for one in &self.asked {
            let mut own = BTreeSet::new();
            for condition in &one.conditions {
                expr::reads(&mut condition.clone(), &mut own);
            }
            for place in one.places() {
                let _was = own.remove(&place);
            }
            read.append(&mut own);
        }
        if let Measure::Cost(price) = &self.measure {
            let mut own = BTreeSet::new();
            expr::reads(&mut price.cost.clone(), &mut own);
            let _was = own.remove(&price.edge);
            read.append(&mut own);
        }
        read
    }
}

/// A hop from a vertex of each row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hop {
    /// The vertex it sets out from.
    pub from: Slot,
    /// The one it comes to.
    pub to: Landing,
    /// The edge, or the list of them for a [`Reach::Many`].
    pub edge: Option<Landing>,
    /// Which way it takes edges.
    pub along: Along,
    /// Which edges.
    pub taken: Taken,
    /// How far.
    pub reach: Reach,
    /// The edges that later hops want between the vertex it comes to and
    /// others. It may leave out one that has them not.
    pub closing: Vec<Closing>,
    /// Where the rows may have the vertex that it is to come to, of all that it
    /// leads to: no other is kept later. One that has nothing there may be led
    /// anywhere.
    pub toward: Option<Slot>,
}

impl Hop {
    /// What it computes on the way.
    fn exprs(&mut self) -> Vec<&mut Expr> {
        let Reach::Many(walks) = &mut self.reach else {
            return Vec::new();
        };
        let asked = walks.asked.iter_mut();
        let conditions = asked.flat_map(|asked| &mut asked.conditions);
        let cost = match &mut walks.measure {
            Measure::Length => None,
            Measure::Cost(price) => Some(&mut price.cost),
        };
        conditions.chain(cost).collect()
    }

    /// The places that it reads or fills, but for its [`Self::exprs`].
    fn places(&self) -> Vec<Slot> {
        let landed = |landing: Landing| match landing {
            Landing::Fill(slot) | Landing::Meet(slot) => slot,
        };
        let mut places = vec![self.from, landed(self.to)];
        places.extend(self.edge.map(landed).into_iter().chain(self.toward));
        if let Reach::Many(walks) = &self.reach {
            places.extend([walks.near, walks.far, walks.walk].into_iter().flatten());
            places.extend(walks.own());
        }
        places
    }
}

/// An edge that a hop wants between two vertices, as one of them has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Closing {
    /// The place of that vertex. It may hold nothing yet.
    pub with: Slot,
    /// Which way it is taken from there.
    pub along: Along,
    /// Its label.
    pub label: EdgeLabel,
}

/// How well the text of a vertex goes with some words, as an index of the words
/// of such texts has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Score {
    /// The place that it is put in.
    pub slot: Slot,
    /// The vertex.
    pub of: Expr,
    /// The words.
    pub words: Expr,
    /// The indexes of the text, by the label of the vertices that each is of.
    pub indexes: Arc<[(NodeLabel, IndexId)]>,
}

impl Score {
    /// It, of what has `labels`: the first of the indexes that is of one of these
    /// is gone by, or one before it.
    pub(crate) fn among(&self, labels: impl Iterator<Item = NodeLabel>) -> Self {
        let place = |label| self.indexes.iter().position(|(of, _)| *of == label);
        let last = labels.filter_map(place).min().unwrap_or(usize::MAX);
        let indexes = self.indexes.iter().take(last.saturating_add(1));
        Self {
            indexes: indexes.copied().collect(),
            ..self.clone()
        }
    }

    /// The index that says it of a vertex that has `labels`, if one does.
    pub(crate) fn index(&self, labels: &[NodeLabel]) -> Option<IndexId> {
        let mut indexes = self.indexes.iter();
        let index = indexes.find(|(label, _)| labels.contains(label));
        index.map(|(_, index)| *index)
    }
}

/// The vertices whose text has some of the words that a score is of, with that.
#[derive(Debug, Clone)]
pub(crate) struct Worded {
    /// Where the vertex goes that the score is of.
    pub vertex: Slot,
    pub score: Score,
    /// How they are taken the best first, a few at a time, if they are.
    pub best: Option<Best>,
}

/// How vertices are taken the best first.
#[derive(Debug, Clone)]
pub(crate) struct Best {
    /// How many there are first.
    pub first: u32,
    /// Where the last row of those for a row says what comes after it, if
    /// anything may.
    pub rest: Slot,
    /// Those of which all that have none of the words come after the others, if
    /// they do.
    pub others: Option<Listed>,
}

/// How a hop takes the edges of a vertex a few at a time, by the value that an
/// index has of them.
#[derive(Debug, Clone)]
pub(crate) struct Paging {
    /// The order of the values.
    pub order: Order,
    /// How many it takes first.
    pub first: u32,
    /// Where the last row of those of a vertex says what comes after it, if
    /// anything may.
    pub rest: Slot,
}

/// Rows of which only the first few are wanted, taken a few at a time.
#[derive(Debug, Clone)]
pub(crate) struct Leading {
    /// What takes the next, from a row that has something in `rest`.
    pub more: Vec<Step>,
    /// The place.
    pub rest: Slot,
    /// What becomes of each row.
    pub steps: Vec<Step>,
    /// The order of the rows after that. Those that come after a row of the
    /// first are not before it by the first of these.
    pub by: Vec<(Expr, Order)>,
    /// How many are wanted.
    pub most: usize,
}

/// Steps carried out for many rows at once, each of which they mark with a
/// number, so that what came of each can be told apart.
#[derive(Debug, Clone)]
pub(crate) struct Branch {
    /// The place of the number.
    pub mark: Slot,
    /// The steps: only ones that treat each row apart from the others.
    pub steps: Vec<Step>,
}

/// Rows made of the rows before them, until no more come of it.
#[derive(Debug, Clone)]
pub(crate) struct Fixpoint {
    /// What finds the rows that are there to begin with.
    pub first: Vec<Step>,
    /// The place of the newest rows, a list with a record for each.
    pub newest: Slot,
    /// What finds the rows that come of the newest ones.
    pub step: Vec<Step>,
    /// The name of each column, and its place after the first and after the
    /// step.
    pub columns: Vec<(String, [Slot; 2])>,
    /// Which rows come of it.
    pub kept: Grown,
}

/// Which of the rows that are made of the rows before them are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grown {
    /// All of them.
    Every,
    /// Each once, and more rows are made of it once.
    Distinct,
    /// The last ones, of which no more come. Where there is a place for a mark that the steps
    /// leave in their rows, these are made for several rows at once.
    Last(Option<Slot>),
}

/// What steps for rows around them begin with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Around {
    /// One row that holds nothing: what they find is the same for all.
    Nothing,
    /// The rows, each with its place among them in this slot.
    Marked(Slot),
}

/// Rows that are found for many rows around them at once, and which of them go on
/// together.
#[derive(Debug, Clone)]
pub(crate) struct Beside {
    /// What finds them, and of what.
    pub around: Around,
    pub steps: Vec<Step>,
    /// Places that they fill.
    pub fills: Vec<Slot>,
    /// Where a row, and one of these, hold what is equal in both.
    pub on: Vec<[Slot; 2]>,
    /// What becomes of two that do not compare.
    pub misfit: Misfit,
    /// What becomes of those that a row is joined to, once for all rows that are
    /// joined by the same.
    pub then: Vec<Step>,
    /// What becomes of a row where nothing is found.
    pub unmatched: Unmatched,
}

/// What becomes of two rows that are joined where they are equal, if they hold values of kinds that
/// do not compare.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Misfit {
    /// It is wrong to ask, as for `=` in GQL and SQL.
    #[default]
    Refused,
    /// They are not equal, as for `=` in Cypher.
    Unequal,
}

impl Misfit {
    /// That of two of which `fact` says that they are equal.
    pub(crate) const fn of(fact: &Expr) -> Self {
        if matches!(fact, Expr::Apply(expr::Function::Operator(_), _)) {
            Self::Unequal
        } else {
            Self::Refused
        }
    }
}

/// A change that is made beside the rest of a query.
#[derive(Debug, Clone)]
pub(crate) struct Aside {
    /// What makes it.
    pub steps: Vec<Step>,
    /// The place of the list of what the steps come to, a record for each row.
    pub rows: Slot,
    /// The name and the place of each column of these.
    pub columns: Vec<(String, Slot)>,
}

/// What becomes of a row where an index does not tell what it is to find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Untold {
    /// It looks at all that there is.
    Everywhere,
    /// It goes on without. So does one that is told of several, of which there
    /// is only one: the others were written to by the same transaction.
    Later,
}

/// What becomes of the list that a row holds once there is a row for each of
/// its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unnested {
    /// Each of them holds it still.
    Kept,
    /// None does: nothing reads it again, from this place.
    Spent(Slot),
}

/// What becomes of a row for which nothing is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unmatched {
    /// It goes on, with NULL for what would have been found.
    Kept,
    /// It ends here.
    Dropped,
}

/// Groupings of the same rows, each by some of the same keys: SQL's `GROUPING
/// SETS`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sets {
    /// Where each key is put, for it to be NULL in the groups of those that
    /// lack it.
    pub keys: Vec<Slot>,
    /// The places of the keys of each.
    pub each: Vec<BTreeSet<usize>>,
}

/// The places that rows have something in after a step.
enum Filled {
    /// These alone.
    Alone(BTreeSet<Slot>),
    /// These, and those that they had something in before it.
    Too(Vec<Slot>),
}

impl Filled {
    /// Has `held`, the places before the step, be those after it.
    fn apply(self, held: &mut BTreeSet<Slot>) {
        match self {
            Self::Alone(slots) => *held = slots,
            Self::Too(slots) => held.extend(slots),
        }
    }
}

/// One thing a query does to its rows.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// A row for each vertex listed, for each row.
    Scan(Slot, Listed),
    /// A row for each vertex of such an id, for each row.
    Seek(Slot, Alike),
    /// A row for each vertex with a label that an index tells of, for each
    /// row.
    Lookup(Slot, NodeLabel, Lookup, Untold),
    /// A row for each place a hop leads.
    Hop(Hop),
    /// A row for each path of several parts that is taken.
    Search(Box<Search>),
    /// As [`Self::Scan`], where no later step reads which vertex it is: a row
    /// may stand for all of them, with how many rows it is in this slot.
    Census(Listed, Slot),
    /// As [`Self::Hop`], where no later step reads what the hop leads to or
    /// by: a row may stand for all these places likewise.
    Tally(Hop, Slot),
    /// A row for each place a hop leads by an edge that an index tells of,
    /// from every vertex, for each row. It puts the vertex where the hop
    /// sets out from.
    Along(Hop, Lookup),
    /// A row for each place a hop leads by an edge that an index tells of,
    /// among those of the vertex it sets out from.
    Near(Hop, Lookup),
    /// As [`Self::Near`], for the next few of these edges.
    Page(Hop, Reading, Paging),
    /// The first few rows of what becomes of these.
    Leading(Box<Leading>),
    /// The rows for which each of these is true.
    Filter(Vec<Expr>),
    /// Another variable.
    Let(Slot, Expr),
    /// The same rows, each with a score.
    Score(Box<Score>),
    /// A row for each vertex whose text has some of the words.
    Worded(Box<Worded>),
    /// The rows that have the vertices nearest to something, or a row for each of
    /// these.
    Nearest(Box<Nearest>),
    /// Adds a vertex of a label in turn, those first whose vectors are nearest to
    /// something.
    Closest(Box<Closest>),
    /// A row for each entry of a list.
    Unnest {
        /// The entry's place.
        entry: Slot,
        /// The list.
        list: Expr,
        /// The place of the entry's number, and the first number.
        number: Option<(Slot, i64)>,
        /// What becomes of the list.
        unnested: Unnested,
    },
    /// The rows in which no edge comes twice in these places.
    DistinctEdges(Vec<Slot>),
    /// The rows in which the walk from a vertex along the edges in these places
    /// comes to no vertex twice, but for its two ends as they say.
    DistinctNodes(Slot, Vec<Slot>, PathEnds),
    /// A row for each match of a pattern, or the row itself.
    Optional(Branch),
    /// A row for each pair of what two branches find of one row.
    Pair {
        /// The rows that are kept.
        left: Branch,
        /// Those that are added to them, marked in the same place.
        right: Branch,
        /// Places that the right fills.
        fills: Vec<Slot>,
    },
    /// A row for each row a query within finds of a row.
    Each {
        /// The query within.
        steps: Vec<Self>,
        /// Places that it fills.
        fills: Vec<Slot>,
        /// What becomes of a row for which it finds none.
        unmatched: Unmatched,
    },
    /// Each row with those that are found beside it.
    Beside(Box<Beside>),
    /// A row for each row that a query within finds of a row, or of those
    /// that it found of it before.
    Fixpoint(Box<Fixpoint>),
    /// The same rows, each with what a change of the graph beside the others
    /// came to. The graph is what it was before the first of these for the
    /// steps in it and those after it, until one changes it.
    Aside(Box<Aside>),
    /// The same rows, after which the graph is as it was changed.
    Current,
    /// One row for each group of rows: the first of it, and the folds.
    Fold {
        /// What the rows of a group have in common; one group of all when
        /// empty, even of none.
        by: Vec<Expr>,
        /// The groupings of the same rows, where there is not the one.
        sets: Option<Sets>,
        /// What is made of each group, and where it is put.
        folds: Vec<(Slot, Fold)>,
        /// Where a row that stands for several alike has how many.
        times: Slot,
    },
    /// Rows of what these places hold alone. Those alike that come together
    /// may go on as one.
    Alike {
        /// The places.
        of: Vec<Slot>,
        /// Where a row that stands for several has how many; `None` when
        /// nobody asks.
        times: Option<Slot>,
    },
    /// Rows of these alone.
    Project(Vec<(Slot, Expr)>, Repeats),
    /// The same rows, each with what is made of the rows around it, those of
    /// a part after another and in its order.
    Window(Box<Window>),
    /// The rows in order.
    Sort(Vec<(Expr, Order)>),
    /// Some of the rows, by their number.
    Slice {
        /// How many go first and are left out.
        skip: Option<Expr>,
        /// How many of the rest are kept.
        most: Option<Expr>,
    },
    /// These rows and another query's, as one set.
    Combine {
        /// How they are put together.
        how: SetOp,
        /// The other query, from the rows that this one began with.
        with: Vec<Self>,
        /// The place of each column here and there.
        columns: Vec<(Slot, Slot)>,
    },
    /// The same rows, each with a value that nobody can tell before.
    Draw(Slot, Drawing),
    /// The same rows, after a change of the graph, but for those that go where a trigger
    /// has it not done.
    Change(Change, Left),
    /// A row for each match of a branch, or the row itself with what is made
    /// where it has none.
    Merge(Branch, Box<Merge>),
}

impl Step {
    /// Whether it gives rows the score that goes to `slot`.
    fn gives(&self, slot: Slot) -> bool {
        matches!(self, Self::Score(score) if score.slot == slot)
    }

    /// Whether each row may go through it apart from the others, and rows of
    /// several origins together. The rows of one stay in their order, if
    /// they go through one after another.
    pub(crate) fn is_by_row(&self) -> bool {
        match self {
            Self::Scan(..)
            | Self::Census(..)
            | Self::Seek(..)
            | Self::Lookup(..)
            | Self::Hop(_)
            | Self::Search(_)
            | Self::Tally(..)
            | Self::Along(..)
            | Self::Near(..)
            | Self::Page(..)
            | Self::Filter(_)
            | Self::Let(..)
            | Self::Score(_)
            | Self::Worded(_)
            | Self::Closest(_)
            | Self::Unnest { .. }
            | Self::DistinctEdges(_)
            | Self::DistinctNodes(..)
            | Self::Alike { .. }
            | Self::Project(_, Repeats::Kept) => true,
            // Where the rows have them, a few are kept of all.
            Self::Nearest(nearest) => matches!(nearest.among, Candidates::Labeled(_)),
            // What they draw is for each row, though others be like it.
            Self::Optional(_) | Self::Pair { .. } | Self::Each { .. } | Self::Fixpoint(_) => {
                !self.draws()
            }
            Self::Fold { .. }
            | Self::Beside(_)
            | Self::Leading(_)
            | Self::Project(_, Repeats::Dropped)
            | Self::Window(_)
            | Self::Sort(_)
            | Self::Slice { .. }
            | Self::Combine { .. }
            | Self::Aside(_)
            | Self::Current
            | Self::Draw(..)
            | Self::Change(..)
            | Self::Merge(..) => false,
        }
    }

    /// Whether it, or a step within it, gives rows values that nobody can tell before.
    pub(crate) fn draws(&self) -> bool {
        self.draws_any(|_| true)
    }

    /// Whether it, or a step within it, draws anything that is `such`.
    pub(crate) fn draws_any(&self, such: fn(&Drawing) -> bool) -> bool {
        self.has(&|step| matches!(step, Self::Draw(_, drawing) if such(drawing)))
    }

    /// Whether it, or a step within it, wants to know how well vertices go with
    /// something, which no part of a graph tells.
    pub(crate) fn scores_texts(&self) -> bool {
        self.has(&|step| {
            matches!(
                step,
                Self::Score(_) | Self::Worded(_) | Self::Nearest(_) | Self::Closest(_)
            )
        })
    }

    /// Whether it, or a step within it, is one that `is_it` says.
    fn has(&self, is_it: &dyn Fn(&Self) -> bool) -> bool {
        let mut within = self.lists().into_iter().flatten();
        is_it(self) || within.any(|step| step.has(is_it))
    }

    /// Adds the names of the indexes that it, or a step within it, looks into to
    /// `names`.
    pub(crate) fn name_indexes<'s>(&'s self, names: &mut BTreeSet<&'s Name>) {
        if let Self::Lookup(_, _, Lookup { index, .. }, _)
        | Self::Along(_, Lookup { index, .. })
        | Self::Near(_, Lookup { index, .. })
        | Self::Page(_, Reading { index, .. }, _) = self
        {
            names.extend(index.name());
        }
        for step in self.lists().into_iter().flatten() {
            step.name_indexes(names);
        }
    }

    /// How many `steps` there are, with those within them.
    pub(crate) fn count(steps: &[Self]) -> usize {
        let within = steps.iter().flat_map(Self::lists).map(Self::count);
        within.fold(steps.len(), usize::saturating_add)
    }

    /// The steps within it, as [`Self::within`].
    fn lists(&self) -> Vec<&[Self]> {
        match self {
            Self::Optional(branch) | Self::Merge(branch, _) => vec![&branch.steps],
            Self::Pair { left, right, .. } => vec![&left.steps, &right.steps],
            Self::Each { steps, .. } | Self::Combine { with: steps, .. } => vec![steps],
            Self::Beside(beside) => vec![&beside.steps, &beside.then],
            Self::Fixpoint(fixpoint) => vec![&fixpoint.first, &fixpoint.step],
            Self::Aside(aside) => vec![&aside.steps],
            Self::Leading(leading) => vec![&leading.more, &leading.steps],
            Self::Scan(..)
            | Self::Census(..)
            | Self::Seek(..)
            | Self::Lookup(..)
            | Self::Hop(_)
            | Self::Search(_)
            | Self::Tally(..)
            | Self::Along(..)
            | Self::Near(..)
            | Self::Page(..)
            | Self::Score(_)
            | Self::Worded(_)
            | Self::Nearest(_)
            | Self::Closest(_)
            | Self::Filter(_)
            | Self::Let(..)
            | Self::Unnest { .. }
            | Self::DistinctEdges(_)
            | Self::DistinctNodes(..)
            | Self::Fold { .. }
            | Self::Alike { .. }
            | Self::Project(..)
            | Self::Window(_)
            | Self::Sort(_)
            | Self::Slice { .. }
            | Self::Current
            | Self::Draw(..)
            | Self::Change(..) => Vec::new(),
        }
    }

    /// Whether the rows that it makes are in an order.
    pub(crate) const fn sorts(&self) -> bool {
        matches!(self, Self::Sort(_) | Self::Window(_))
    }

    /// Whether what it makes of rows in order is in the same order, if it
    /// goes through them one after another.
    pub(crate) const fn keeps_order(&self) -> bool {
        matches!(
            self,
            Self::Score(_) | Self::Project(..) | Self::Slice { .. }
        )
    }

    /// What it computes of a row, but for the steps within. A change says
    /// nothing here or in [`Self::places`]: steps among which there is one
    /// are carried out as they are written.
    pub(crate) fn exprs(&mut self) -> Vec<&mut Expr> {
        match self {
            Self::Filter(all) => all.iter_mut().collect(),
            Self::Seek(_, ids) => ids.exprs(),
            Self::Let(_, value) => vec![value],
            Self::Score(score) => vec![&mut score.of, &mut score.words],
            Self::Worded(worded) => vec![&mut worded.score.words],
            Self::Nearest(nearest) => nearest.exprs(),
            Self::Closest(closest) => closest.exprs(),
            Self::Lookup(_, _, lookup, _) | Self::Along(_, lookup) | Self::Near(_, lookup) => {
                lookup.exprs()
            }
            Self::Page(_, reading, _) => reading.exprs(),
            Self::Hop(hop) => hop.exprs(),
            Self::Search(search) => search.exprs().collect(),
            Self::Unnest { list, .. } => vec![list],
            Self::Fold { by, folds, .. } => {
                let mut exprs: Vec<_> = by.iter_mut().collect();
                for (_, fold) in folds {
                    exprs.extend(fold.exprs());
                }
                exprs
            }
            Self::Project(columns, _) => columns.iter_mut().map(|(_, value)| value).collect(),
            Self::Draw(_, drawing) => drawing.exprs().iter_mut().collect(),
            Self::Window(window) => window.exprs(),
            Self::Sort(keys) => keys.iter_mut().map(|(key, _)| key).collect(),
            Self::Leading(leading) => leading.by.iter_mut().map(|(key, _)| key).collect(),
            Self::Slice { skip, most } => [skip, most].into_iter().flatten().collect(),
            Self::Scan(..)
            | Self::Census(..)
            | Self::Tally(..)
            | Self::DistinctEdges(_)
            | Self::DistinctNodes(..)
            | Self::Optional(_)
            | Self::Pair { .. }
            | Self::Each { .. }
            | Self::Beside(_)
            | Self::Fixpoint(_)
            | Self::Alike { .. }
            | Self::Combine { .. }
            | Self::Aside(_)
            | Self::Current
            | Self::Change(..)
            | Self::Merge(..) => Vec::new(),
        }
    }

    /// Whether it may change the graph, but for the steps within it.
    pub(crate) const fn changes(&self) -> bool {
        matches!(self, Self::Change(..) | Self::Merge(..))
    }

    /// The steps within it.
    pub(crate) fn within(&mut self) -> Vec<&mut Vec<Self>> {
        match self {
            Self::Optional(branch) => vec![&mut branch.steps],
            Self::Pair { left, right, .. } => vec![&mut left.steps, &mut right.steps],
            Self::Each { steps, .. } => vec![steps],
            Self::Beside(beside) => vec![&mut beside.steps, &mut beside.then],
            Self::Fixpoint(fixpoint) => vec![&mut fixpoint.first, &mut fixpoint.step],
            Self::Aside(aside) => vec![&mut aside.steps],
            Self::Leading(leading) => vec![&mut leading.more, &mut leading.steps],
            Self::Combine { with, .. } => vec![with],
            Self::Merge(matcher, _) => vec![&mut matcher.steps],
            Self::Scan(..)
            | Self::Census(..)
            | Self::Seek(..)
            | Self::Lookup(..)
            | Self::Hop(_)
            | Self::Search(_)
            | Self::Tally(..)
            | Self::Along(..)
            | Self::Near(..)
            | Self::Page(..)
            | Self::Filter(_)
            | Self::Let(..)
            | Self::Score(_)
            | Self::Worded(_)
            | Self::Nearest(_)
            | Self::Closest(_)
            | Self::Unnest { .. }
            | Self::DistinctEdges(_)
            | Self::DistinctNodes(..)
            | Self::Fold { .. }
            | Self::Alike { .. }
            | Self::Project(..)
            | Self::Window(_)
            | Self::Sort(_)
            | Self::Slice { .. }
            | Self::Current
            | Self::Draw(..)
            | Self::Change(..) => Vec::new(),
        }
    }

    /// Has `held`, the places that the rows before it have something in, be those
    /// of the rows after it, but for what a branch of it finds.
    fn holds(&self, held: &mut BTreeSet<Slot>) {
        self.filled().apply(held);
    }

    /// What it does to the places that the rows before it have something in.
    fn filled(&self) -> Filled {
        if let Self::Project(columns, _) = self {
            Filled::Alone(columns.iter().map(|(slot, _)| *slot).collect())
        } else if let Self::Combine { columns, .. } = self {
            Filled::Alone(columns.iter().map(|(here, _)| *here).collect())
        } else {
            Filled::Too(self.places())
        }
    }

    /// The places it reads or fills, but for its [`Self::exprs`] and the
    /// steps [`Self::within`].
    pub(crate) fn places(&self) -> Vec<Slot> {
        match self {
            Self::Scan(slot, _)
            | Self::Seek(slot, _)
            | Self::Lookup(slot, ..)
            | Self::Census(_, slot)
            | Self::Let(slot, _)
            | Self::Draw(slot, _) => vec![*slot],
            Self::Score(score) => vec![score.slot],
            Self::Nearest(nearest) => nearest.places(),
            Self::Closest(closest) => vec![closest.vertex, closest.rest],
            Self::Worded(worded) => {
                let rest = worded.best.iter().map(|best| best.rest);
                rest.chain([worded.vertex, worded.score.slot]).collect()
            }
            Self::Hop(hop)
            | Self::Tally(hop, _)
            | Self::Along(hop, _)
            | Self::Near(hop, _)
            | Self::Page(hop, ..) => {
                let mut places = hop.places();
                if let Self::Page(.., paging) = self {
                    places.push(paging.rest);
                } else if let Self::Tally(_, times) = self {
                    places.push(*times);
                }
                places
            }
            Self::Search(search) => search.places().collect(),
            Self::Unnest { entry, number, .. } => {
                let number = number.map(|(slot, _)| slot);
                [Some(*entry), number].into_iter().flatten().collect()
            }
            Self::DistinctEdges(slots) => slots.clone(),
            Self::DistinctNodes(start, edges, _) => [&[*start], edges.as_slice()].concat(),
            Self::Optional(Branch { mark, .. }) => vec![*mark],
            Self::Pair { left, right, fills } => {
                [&[left.mark, right.mark], fills.as_slice()].concat()
            }
            Self::Each { fills, .. } => fills.clone(),
            Self::Beside(beside) => {
                let on = beside.on.iter().flatten();
                beside.fills.iter().chain(on).copied().collect()
            }
            Self::Fixpoint(fixpoint) => {
                let columns = fixpoint.columns.iter().flat_map(|(_, places)| *places);
                let mark = match fixpoint.kept {
                    Grown::Last(mark) => mark,
                    Grown::Every | Grown::Distinct => None,
                };
                columns.chain([fixpoint.newest]).chain(mark).collect()
            }
            Self::Leading(leading) => vec![leading.rest],
            Self::Fold {
                sets, folds, times, ..
            } => {
                let folds = folds.iter().map(|(slot, _)| *slot);
                let keys = sets.iter().flat_map(|sets| &sets.keys).copied();
                folds.chain(keys).chain([*times]).collect()
            }
            Self::Window(window) => window.places().collect(),
            Self::Alike { of, times } => of.iter().copied().chain(*times).collect(),
            Self::Project(columns, _) => columns.iter().map(|(slot, _)| *slot).collect(),
            Self::Combine { columns, .. } => columns
                .iter()
                .flat_map(|(here, there)| [*here, *there])
                .collect(),
            Self::Aside(aside) => {
                let columns = aside.columns.iter().map(|(_, slot)| *slot);
                columns.chain([aside.rows]).collect()
            }
            Self::Change(change, _) => change.places(),
            Self::Merge(_, merge) => merge.places(),
            Self::Filter(_) | Self::Sort(_) | Self::Slice { .. } | Self::Current => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::change::Drawing;

    use super::{
        Along, Around, Asked, Beside, Branch, Chosen, Expr, Fixpoint, Grown, Hop, Landing, Leading,
        Listed, Measure, Misfit, Once, Reach, Repeats, Slot, Step, Taken, Told, Unmatched, Walks,
    };

    /// What makes a step of the steps of its two parts.
    type Parted = fn([Vec<Step>; 2]) -> Step;

    /// One for each kind of step that has two.
    const PARTED: [Parted; 4] = [
        |[left, right]| Step::Pair {
            left: branch(left),
            right: branch(right),
            fills: Vec::new(),
        },
        |[steps, then]| {
            Step::Beside(Box::new(Beside {
                around: Around::Nothing,
                steps,
                fills: Vec::new(),
                on: Vec::new(),
                misfit: Misfit::Refused,
                then,
                unmatched: Unmatched::Dropped,
            }))
        },
        |[first, step]| {
            Step::Fixpoint(Box::new(Fixpoint {
                first,
                newest: Slot(0),
                step,
                columns: Vec::new(),
                kept: Grown::Every,
            }))
        },
        |[more, steps]| {
            Step::Leading(Box::new(Leading {
                more,
                rest: Slot(0),
                steps,
                by: Vec::new(),
                most: 1,
            }))
        },
    ];

    const fn branch(steps: Vec<Step>) -> Branch {
        Branch {
            mark: Slot(0),
            steps,
        }
    }

    #[test]
    fn a_step_draws_if_either_of_its_parts_does() {
        let drawing = || vec![Step::Draw(Slot(1), Drawing::Fraction)];
        for of in PARTED {
            assert!(of([drawing(), Vec::new()]).draws());
            assert!(of([Vec::new(), drawing()]).draws());
            assert!(!of([Vec::new(), Vec::new()]).draws());
        }
    }

    #[test]
    fn steps_are_counted_with_those_within_them() {
        let two = || {
            vec![
                Step::Draw(Slot(1), Drawing::Fraction),
                Step::Draw(Slot(2), Drawing::Fraction),
            ]
        };
        for of in PARTED {
            assert_eq!(Step::count(&[of([two(), Vec::new()])]), 3);
            let within = of([two(), vec![of([two(), two()])]]);
            assert_eq!(Step::count(&[within, of([Vec::new(), two()])]), 11);
        }
    }

    fn walks(least: usize, chosen: Chosen) -> Walks {
        Walks {
            least,
            most: None,
            once: Once::Nothing,
            chosen,
            measure: Measure::Length,
            asked: Vec::new(),
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        }
    }

    #[test]
    fn the_shortest_alone_are_looked_for_from_both_ends() {
        for (least, chosen, are_shortest) in [
            (0, Chosen::Paths(1), true),
            (1, Chosen::Lengths(1), true),
            (2, Chosen::Paths(1), false),
            (1, Chosen::Paths(2), false),
            (1, Chosen::All, false),
        ] {
            let of = walks(least, chosen);
            assert_eq!(of.are_shortest(), are_shortest, "{of:?}");
        }
        let mut asking = walks(1, Chosen::Paths(1));
        asking.asked.push(Asked {
            near: None,
            edge: Slot::FIRST,
            far: None,
            conditions: Vec::new(),
        });
        assert!(!asking.are_shortest());
    }

    #[test]
    fn the_places_of_a_hop_are_those_of_its_walks_too() {
        let walks = Walks {
            near: Some(Slot(2)),
            far: Some(Slot(3)),
            walk: Some(Slot(4)),
            ..walks(0, Chosen::All)
        };
        let hop = |reach| Hop {
            from: Slot(0),
            to: Landing::Meet(Slot(1)),
            edge: None,
            along: Along::Out,
            taken: Taken::None,
            reach,
            toward: None,
            closing: Vec::new(),
        };
        let places = |reach| Step::Hop(hop(reach)).places().len();
        assert_eq!(places(Reach::One), 2);
        assert_eq!(places(Reach::Many(Box::new(walks))), 5);
    }

    #[test]
    fn walks_read_of_a_row_what_no_edge_of_them_has() {
        let asked = Asked {
            near: Some(Slot(5)),
            edge: Slot(6),
            far: Some(Slot(7)),
            conditions: (5..9).map(|place| Expr::Bound(Slot(place))).collect(),
        };
        let walks = Walks {
            least: 1,
            most: None,
            once: Once::Edges,
            chosen: Chosen::All,
            measure: Measure::Length,
            asked: vec![asked],
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        };
        assert_eq!(walks.reads().into_iter().collect::<Vec<_>>(), [Slot(8)]);
    }

    #[test]
    fn a_step_that_looks_at_all_rows_at_once_is_not_by_row() {
        assert!(Step::Scan(Slot(0), Listed::Every).is_by_row());
        assert!(Step::Project(Vec::new(), Repeats::Kept).is_by_row());
        assert!(!Step::Project(Vec::new(), Repeats::Dropped).is_by_row());
    }
}
