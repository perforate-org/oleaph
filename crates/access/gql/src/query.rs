//! A query on its way from its text to its answer.

pub(crate) mod aftermath;
mod afterwards;
pub(crate) mod answer;
pub(crate) mod cause;
pub(crate) mod draft;
pub(crate) mod edit;
mod heading;
pub(crate) mod recalled;
pub(crate) mod statement;
pub(crate) mod system;
pub(crate) mod writer;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;

use self::answer::{Answered, Unplaced};
use crate::catalog::Catalog;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::parsed::prepared::Prepared;
use crate::parsed::{Parsed, Unfit};
use crate::plan::column::ResultColumn;
use crate::plan::given::Given;
use crate::plan::lower::Ending;
use crate::plan::{Plan, Step};
use crate::row::Row;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};
use crate::spread::asked::Asked;
use crate::spread::list::Place;
use crate::spread::{Parted, Spread};
use oleaph_shares::{Lease, Room};

/// A query that can run.
#[derive(Debug)]
pub struct Query {
    asked: Asked,
    prepared: Arc<Prepared>,
    room: Room,
}

impl Query {
    /// The query `parsed` by the names in `catalog`, its parameters `$name`
    /// the values of `parameters`.
    ///
    /// # Errors
    ///
    /// [`Unfit::Refused`].
    pub fn new(
        parsed: &Parsed,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Self, Unfit> {
        let prepared = parsed.prepared(catalog, parameters)?;
        let given = Given::new(parameters.clone());
        let asked = Asked::new(parsed.text().clone(), given, Arc::clone(&prepared.names));
        Ok(Self {
            asked,
            prepared,
            room: Room::default(),
        })
    }

    /// The same, which takes its memory of `room`.
    #[must_use]
    pub fn in_room(self, room: Room) -> Self {
        Self { room, ..self }
    }

    /// The names in it that the catalog has no number for. Nothing goes by
    /// them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.prepared.lowered.unknown
    }

    /// The names of the indexes that it looks into.
    #[must_use]
    pub fn indexes(&self) -> BTreeSet<&Name> {
        self.prepared.lowered.plan.indexes()
    }

    /// Whether the edges that it names go by the same numbers in `newer`, a
    /// newer catalog than the one that it went by.
    #[must_use]
    pub fn holds_by(&self, newer: &Catalog) -> bool {
        self.prepared.lowered.holds_by(newer)
    }

    /// Whether it leaves out to look at what the tables of its catalog say
    /// already.
    #[must_use]
    pub fn heeds(&self) -> bool {
        !self.prepared.lowered.told.is_empty()
    }

    /// Whether a graph that had `mark` for whoever queries it is as the tables
    /// say that this [heeds](Self::heeds). If not, it is of a moment before
    /// they held, and by [`Catalog::unheeded`] the query finds what is there.
    #[must_use]
    pub fn is_sure(&self, mark: Option<Mark>) -> bool {
        !self.heeds() || mark >= Some(self.prepared.lowered.sure)
    }

    /// What it finds in `graph`: a part that is the whole graph answers it,
    /// or else each takes the rows as far as it can.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn spread<'q, G: Parted>(
        &'q self,
        graph: &'q G,
    ) -> Result<Found<'q, 'q, G>, Broken<G::Error>> {
        let mut run = self.begun(graph);
        let plan = &self.prepared.lowered.plan;
        let spread = self.over(graph);
        // How well texts go with words, and what is drawn, no part tells.
        let is_for_one = !plan
            .steps
            .iter()
            .any(|step| step.scores_texts() || step.draws());
        let rows = if is_for_one && let Some(rows) = spread.found(&mut run).await? {
            rows
        } else {
            let began = vec![Row::default()];
            let steps = spread.steps(&mut run, Place::default(), &plan.steps, began);
            steps.await?
        };
        let lease = run.take(Weigh::weigh_all(&rows))?;
        Ok(Found {
            run,
            columns: &self.prepared.columns,
            plan,
            rows,
            _lease: lease,
        })
    }

    /// What it finds in `graph`, all of which is read from here.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn run<'q, G: Graph>(
        &'q self,
        graph: &'q G,
    ) -> Result<Found<'q, 'q, G>, Broken<G::Error>> {
        let plan = &self.prepared.lowered.plan;
        Found::of(plan, &self.prepared.columns, self.begun(graph)).await
    }

    /// What it does, one step after another.
    fn steps(&self) -> &[Step] {
        &self.prepared.lowered.plan.steps
    }

    /// It, whose rows go to where `graph` is.
    const fn over<'q, G: Parted>(&'q self, graph: &'q G) -> Spread<'q, G> {
        Spread::new(graph, &self.asked)
    }

    /// It in `graph`, of which it has read nothing yet.
    fn begun<'g, G: Graph>(&self, graph: &'g G) -> Run<'g, G> {
        let layouts = self.prepared.lowered.layouts.clone();
        let run = Run::new(graph, layouts).given(self.asked.given().clone());
        run.in_room(&self.room)
    }
}

/// What a query found: rows that still hold vertices and edges.
#[derive(Debug)]
pub struct Found<'q, 'run, G> {
    run: Run<'run, G>,
    columns: &'q [ResultColumn],
    plan: &'q Plan,
    rows: Vec<Row>,
    /// What they take.
    _lease: Lease,
}

impl<'q, 'run, G: Graph> Found<'q, 'run, G> {
    /// What `plan`, which returns `columns`, finds in the graph as `run`
    /// knows it, all of which is read from here.
    pub(crate) async fn of(
        plan: &'q Plan,
        columns: &'q [ResultColumn],
        mut run: Run<'run, G>,
    ) -> Result<Self, Broken<G::Error>> {
        let rows = run.steps(&plan.steps, vec![Row::default()]).await?;
        let lease = run.take(Weigh::weigh_all(&rows))?;
        Ok(Self {
            run,
            columns,
            plan,
            rows,
            _lease: lease,
        })
    }

    /// The mark that the graph had for whoever queries it, if any was read:
    /// a newer one than that of the catalog that the query goes by tells
    /// that there are other indexes since.
    #[must_use]
    pub const fn mark(&self) -> Option<Mark> {
        self.run.mark()
    }

    /// As [`Run::conform`].
    pub(crate) async fn conform(&mut self) -> Result<(), Broken<G::Error>> {
        self.run.conform().await
    }

    /// The `rows` that `query` comes to, as `run` knows the graph.
    fn came(query: &'q Query, run: Run<'run, G>, rows: Vec<Row>, lease: Lease) -> Self {
        Self {
            run,
            columns: &query.prepared.columns,
            plan: &query.prepared.lowered.plan,
            rows,
            _lease: lease,
        }
    }

    /// The graph as it is known now, which is to be [given back](Self::going_on).
    pub(crate) fn taken(&mut self) -> Run<'run, G> {
        self.run.taken()
    }

    /// The same of the graph as `run` knows it.
    pub(crate) fn going_on(self, run: Run<'run, G>) -> Self {
        Self { run, ..self }
    }

    /// The graph as it is known now.
    pub(crate) fn into_run(self) -> Run<'run, G> {
        self.run
    }

    /// It as an answer, the graph shown by the names in `catalog`, but for
    /// the ids of new vertices.
    pub(crate) async fn unplaced(
        &mut self,
        catalog: &Catalog,
    ) -> Result<Answered<Unplaced>, Broken<G::Error>> {
        let rows = self.rows.as_slice();
        match self.plan.ending {
            Ending::Result => {
                let places = &self.plan.columns;
                answer::answer(self.run.known(), self.columns, places, rows, catalog).await
            }
            Ending::Counted => Ok(Answered::Named(Unplaced::counting(rows.len()))),
            Ending::Silent => Ok(Answered::Named(Unplaced::counting(0))),
        }
    }

    /// It as an answer, the graph shown by the names in `catalog`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn answer(&mut self, catalog: &Catalog) -> Result<Answered, Broken<G::Error>> {
        Ok(match self.unplaced(catalog).await? {
            Answered::Named(answer) => Answered::Named(answer.whole()),
            Answered::Numbered(answer) => Answered::Numbered(answer.whole()),
        })
    }
}
