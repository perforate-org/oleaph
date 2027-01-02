//! A query that changes the graph, on its way from its text to what it
//! changes.

pub(super) mod afterwards;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use self::afterwards::{Afterwards, Doer, Everyone};
use super::Found;
use super::answer::{Answered, Unplaced};
use super::heading::heading;
use crate::catalog::Catalog;
use crate::catalog::index::{Carriers, IndexId};
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::table::Rows;
use crate::catalog::table::alteration::{Alteration, Moving};
use crate::catalog::table::constraint::timing::Timed;
use crate::catalog::table::sequence::Sequence;
use crate::parsed::defining::views::series::done;
use crate::parsed::defining::views::triggers::reacted;
use crate::parsed::indexing::Dependents;
use crate::parsed::prepared::Prepared;
use crate::parsed::{Parsed, Unfit};
use crate::plan::change::{Drawing, Leaving};
use crate::plan::given::Given;
use crate::plan::lower::{Ending, Purpose};
use crate::run::change::clear;
use crate::run::change::reckon::Reckoner;
use crate::run::change::refer;
use crate::run::change::within::{self, Whereabouts};
use crate::run::facts::Facts;
use crate::run::facts::changed::Changes;
use crate::run::facts::claims::Claimed;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run, apart};
use oleaph_shares::{Lease, Room};

/// A query that may change the graph and can run.
///
/// It changes nothing by itself: it reads a graph that stays as it is, sees
/// its own changes on top of that, and says in the end what they come to.
#[derive(Debug)]
pub struct Edit {
    parsed: Parsed,
    prepared: Arc<Prepared>,
    given: Given,
}

impl Edit {
    /// The query `parsed` by the names in `catalog`, its parameters `$name`
    /// the values of `parameters`.
    ///
    /// # Errors
    ///
    /// [`Unfit::Refused`] with
    /// [`Refused::Unlearned`](crate::Refused::Unlearned) when it writes
    /// names that `catalog` has no number for.
    pub fn new(
        parsed: &Parsed,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Self, Unfit> {
        let purpose = Purpose::Change(parsed.ending());
        let prepared = parsed.prepared_for(purpose, catalog, parameters)?;
        let given = Given::new(parameters.clone());
        let parsed = parsed.clone();
        Ok(Self {
            parsed,
            prepared,
            given,
        })
    }

    /// The names that it looks for and the catalog has no number for.
    /// Nothing goes by them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.prepared.lowered.unknown
    }

    /// As [`Query::indexes`](crate::Query::indexes).
    #[must_use]
    pub fn indexes(&self) -> BTreeSet<&Name> {
        self.prepared.lowered.plan.indexes()
    }

    /// As [`Query::holds_by`](crate::Query::holds_by).
    #[must_use]
    pub fn holds_by(&self, newer: &Catalog) -> bool {
        self.prepared.lowered.holds_by(newer)
    }

    /// Whether its answer tells anything: what it returns, or how many rows
    /// it changed.
    #[must_use]
    pub fn tells(&self) -> bool {
        match self.prepared.lowered.plan.ending {
            Ending::Result | Ending::Counted => true,
            Ending::Silent => false,
        }
    }

    /// Whether its answer is what it returns.
    pub(super) fn returns(&self) -> bool {
        matches!(self.prepared.lowered.plan.ending, Ending::Result)
    }

    /// Whether it may have [others told](crate::Answer::notices) of something.
    #[must_use]
    pub fn notifies(&self) -> bool {
        self.draws_any(|drawing| matches!(drawing, Drawing::Notice(_)))
    }

    /// Whether it may set a sequence to a number.
    #[must_use]
    pub fn sets_numbers(&self) -> bool {
        self.draws_any(|drawing| matches!(drawing, Drawing::Set(..)))
    }

    /// Whether it draws what `is_so`.
    fn draws_any(&self, is_so: fn(&Drawing) -> bool) -> bool {
        let mut steps = self.prepared.lowered.plan.steps.iter();
        steps.any(|step| step.draws_any(is_so))
    }

    /// The first vertex that it finds by its id, as far as that is known
    /// without the graph: near it is a good place to run.
    #[must_use]
    pub fn heading(&self) -> Option<GlobalVertexId> {
        heading(&self.prepared.lowered.plan.steps, &self.given)
    }

    /// What it comes to after the edits of `draft`, all of whose graph is
    /// read from here.
    ///
    /// # Errors
    ///
    /// [`Broken`], with [`Fault::Breach`] when it leaves something that does
    /// not keep to the tables of the catalog. The edits before it are of no use then either: all of
    /// them are made or none.
    pub async fn run<'q, 'run, G: Graph>(
        &'q self,
        draft: Draft<'run, G>,
    ) -> Result<Edited<'q, 'run, G>, Broken<G::Error>> {
        let Draft { mut run, catalog } = draft;
        // What was done to rows with no statement is nothing for triggers.
        let _before = run.known().facts_mut().witnessed();
        let mut found = self.found(run).await?;
        found.conform().await?;
        self.follow(found.run(), (&Everyone(&catalog), &catalog))
            .await?;
        Ok(Edited { found, catalog })
    }

    /// Has triggers do what they do after it, which is over and left the graph as `run` has it,
    /// by the names in `catalog`, each of their statements as `doer` does it.
    pub(super) async fn follow<G: Graph>(
        &self,
        run: &mut Run<'_, G>,
        (doer, catalog): (&impl Doer, &Catalog),
    ) -> Result<(), Broken<G::Error>> {
        if run.known().facts().reactions().follow() {
            let doings = done(&self.parsed, catalog);
            let mut after = Afterwards::new(doer, catalog, self.given.all());
            apart(|| after.follow(run, &doings)).await?;
            *run = run.taken().given(self.given.clone());
        }
        Ok(())
    }

    /// What it finds in the graph as `run` knows it, which it changes there.
    pub(crate) async fn found<'q, 'run, G: Graph>(
        &'q self,
        run: Run<'run, G>,
    ) -> Result<Found<'q, 'run, G>, Broken<G::Error>> {
        let run = run.given(self.given.clone());
        Found::of(&self.prepared.lowered.plan, &self.prepared.columns, run).await
    }
}

/// A graph and what edits, one after another, would change of it: each sees
/// what those before it did.
#[derive(Debug)]
pub struct Draft<'q, G> {
    run: Run<'q, G>,
    /// What the edits go by.
    catalog: Catalog,
}

impl<'q, G: Graph> Draft<'q, G> {
    /// `graph`, of which nothing is changed. What is changed keeps the
    /// entries of the indexes in `catalog`, which the edits are to go by,
    /// and keeps to its tables.
    #[must_use]
    pub fn of(graph: &'q G, catalog: &Catalog) -> Self {
        Self {
            run: Run::changing(graph, catalog, reacted(catalog)),
            catalog: catalog.clone(),
        }
    }

    /// `graph` as `written` left it, which is of the same graph.
    #[must_use]
    pub fn resumed(graph: &'q G, written: Written) -> Self {
        Self {
            run: Run::resumed(graph, written.facts),
            catalog: written.catalog,
        }
    }

    /// The same, which takes its memory of `room`.
    #[must_use]
    pub fn in_room(self, room: &Room) -> Self {
        Self {
            run: self.run.in_room(room),
            ..self
        }
    }

    /// The graph as `run` left it, for edits by `catalog`.
    pub(crate) const fn from_run(run: Run<'q, G>, catalog: Catalog) -> Self {
        Self { run, catalog }
    }

    /// The graph as it leaves it, and what its edits go by.
    pub(crate) fn into_run(self) -> (Run<'q, G>, Catalog) {
        (self.run, self.catalog)
    }

    /// It from here on by `catalog`, a newer one than it went by.
    #[must_use]
    pub fn by(mut self, catalog: &Catalog) -> Self {
        let facts = self.run.known().facts_mut();
        facts.go_by(catalog);
        *facts = std::mem::take(facts).reacting(reacted(catalog));
        self.catalog = catalog.clone();
        self
    }

    /// Has each row of the table of `rows` in `catalog`, which it goes by, keep
    /// to it: the greatest number that one has already, by what numbers them.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Breach`] when one cannot keep to it.
    pub async fn adapt(
        &mut self,
        (catalog, rows): (&Catalog, Rows),
        extent: Whereabouts,
    ) -> Result<BTreeMap<Sequence, i64>, Broken<G::Error>> {
        within::adapted(self.run.known(), (catalog, rows), extent).await
    }

    /// Has index `id` of `carriers`, one of the catalog that it goes by and none
    /// that the graph has any entry of, have its entries in the end.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn fill(
        &mut self,
        (id, carriers): (IndexId, Carriers),
        extent: Whereabouts,
    ) -> Result<(), Broken<G::Error>> {
        within::filled(self.run.known(), (id, carriers), extent).await
    }

    /// Whether anything has the label of `rows`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn is_any(
        &mut self,
        rows: Rows,
        extent: Whereabouts,
    ) -> Result<bool, Broken<G::Error>> {
        within::is_any(self.run.known(), rows, extent).await
    }

    /// It from here on by `catalog`, which calls something otherwise than the one
    /// that it went by and says the same: also what rows have in a column that is
    /// as `moving` says, with where they may be.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Shared`] when that is not the table's alone.
    pub async fn recall(
        &mut self,
        catalog: &Catalog,
        moving: Option<(Moving, Whereabouts)>,
    ) -> Result<(), Broken<G::Error>> {
        self.catalog = catalog.clone();
        within::recalled(self.run.known(), catalog, moving).await
    }

    /// Has each row of the table of `rows`, which may be in `extent`, have in a column what
    /// `altered` says of what it has now, before the table is altered so.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Breach`] when what that says is nothing for the column.
    pub async fn work(
        &mut self,
        (rows, altered): (Rows, &Alteration),
        extent: Whereabouts,
    ) -> Result<(), Broken<G::Error>> {
        within::worked(self.run.known(), (rows, altered), extent).await
    }

    /// Has everything go that has a label of one of `tables`, each with where that
    /// may be: all of those whose rows are in need of others among them. An edge of
    /// no table goes with a row that it leaves or comes to as `beside` says, and is
    /// in the way otherwise.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn empty(
        &mut self,
        tables: &BTreeMap<Rows, Whereabouts>,
        beside: Dependents,
    ) -> Result<(), Broken<G::Error>> {
        let leaving = match beside {
            Dependents::Go => Leaving::WithEdges,
            Dependents::Hold => Leaving::Bare,
        };
        within::emptied(self.run.known(), tables, leaving).await
    }

    /// Nothing, unless one of `vertices` or of those that it writes has an edge that
    /// is in the way once the rows of `going` go by `catalog`: one of none of these
    /// that does not go with what it is at.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::HasEdges`] when one has.
    pub async fn part_with(
        &mut self,
        (catalog, going): (&Catalog, &BTreeSet<Rows>),
        vertices: &[GlobalVertexId],
    ) -> Result<(), Broken<G::Error>> {
        if clear::is_tied(self.run.known(), (catalog, going), vertices).await? {
            return Err(Fault::HasEdges.into());
        }
        Ok(())
    }

    /// Has rows be held against what they name as `timed` says from here on, as far
    /// as that may wait: now, where they waited and do not any more.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Breach`] when some name what is not there.
    pub async fn heed(&mut self, timed: &Timed) -> Result<(), Broken<G::Error>> {
        refer::heed(self.run.known(), timed).await
    }

    /// The memory that it takes, which stays taken until that is dropped: hold it
    /// while what it [comes to](Self::conclude) is being changed.
    pub fn staying(&mut self) -> Staying {
        Staying {
            _lease: self.run.known().facts_mut().staying(),
        }
    }

    /// What is to be changed by all the edits, which are over: rows name others
    /// that are there, as far as that could wait.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::Breach`] when some do not, with
    /// [`Fault::Unordered`] when a vertex is to have a value that an index it
    /// belongs in cannot tell of, and with [`Fault::Taken`] when two are to have
    /// one that only one may.
    pub async fn conclude(self) -> Result<Changes, Broken<G::Error>> {
        self.run.conclude().await
    }

    /// What the edits so far read and would change, to go on from later.
    #[must_use]
    pub fn into_written(self) -> Written {
        let mut facts = self.run.into_facts();
        facts.forget();
        Written {
            facts,
            catalog: self.catalog,
        }
    }
}

/// The memory that edits took.
#[derive(Debug)]
#[must_use]
pub struct Staying {
    _lease: Lease,
}

/// What edits read of a graph and would change of it, apart from the graph:
/// it is kept while nobody asks anything.
#[derive(Debug, Clone)]
pub struct Written {
    facts: Facts,
    catalog: Catalog,
}

impl Written {
    /// What is to be changed by all the edits so far, some of which may still
    /// lack something: [`Draft::conclude`] tells.
    ///
    /// # Errors
    ///
    /// As [`Draft::conclude`].
    pub fn changes(&self) -> Result<Changes, Fault> {
        self.facts.changes(&Reckoner::default())
    }

    /// What came to have a value that only one may since this was last asked. It
    /// is for the graph to say who has those: [`Self::grant`] goes by that.
    ///
    /// Whoever never asks hears of it once the changes are to be made.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when the edits gave one to two.
    pub fn claim(&mut self) -> Result<Claimed, Fault> {
        self.facts.claim(&Reckoner::default())
    }

    /// Nothing, if nobody has what is `claimed`, where the graph has `held` under
    /// each of its keys, but for what the edits took it from.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when somebody has.
    pub fn grant(&self, claimed: &Claimed, held: &[Option<Vec<u8>>]) -> Result<(), Fault> {
        self.facts.grant((claimed, held), &Reckoner::default())
    }

    /// Has the new vertices in `numbers` be known by the ids that they are
    /// to get: the edits that follow show them, and find them by them.
    pub fn number(&mut self, numbers: BTreeMap<GlobalVertexId, GlobalVertexId>) {
        self.facts.number(numbers);
    }
}

/// What an edit that ran found, and what it and those before it would change.
#[derive(Debug)]
pub struct Edited<'q, 'run, G> {
    found: Found<'q, 'run, G>,
    catalog: Catalog,
}

impl<'run, G: Graph> Edited<'_, 'run, G> {
    /// What it found as an answer, the graph shown by the names in
    /// `catalog`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn answer(
        &mut self,
        catalog: &Catalog,
    ) -> Result<Answered<Unplaced>, Broken<G::Error>> {
        self.found.unplaced(catalog).await
    }

    /// As [`Found::mark`].
    #[must_use]
    pub const fn mark(&self) -> Option<Mark> {
        self.found.mark()
    }

    /// The graph as it leaves it, for the next edit.
    #[must_use]
    pub fn into_draft(self) -> Draft<'run, G> {
        Draft {
            run: self.found.into_run(),
            catalog: self.catalog,
        }
    }
}
