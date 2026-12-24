//! A query on its way from its text to its answer.

pub(crate) mod answer;
pub(crate) mod edit;
#[cfg(feature = "json")]
pub mod json;

use std::collections::BTreeMap;

use leaph_gql::Value;

use self::answer::{Answered, Placed};
use crate::catalog::Catalog;
use crate::parsed::{Parsed, Unfit};
use crate::plan::lower::{Lowered, Purpose};
use crate::plan::{Plan, Slot};
use crate::row::Row;
use crate::run::changed::Changes;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};
use crate::spread::asked::Asked;
use crate::spread::list::Place;
use crate::spread::{Parted, Spread};

/// A query that can run.
#[derive(Debug)]
pub struct Query {
    asked: Asked,
    lowered: Lowered,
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
        let lowered = parsed.lowered(Purpose::Read, catalog, parameters)?;
        let asked = Asked::new(parsed.text(), parameters, catalog, &lowered);
        Ok(Self { asked, lowered })
    }

    /// The names in it that the catalog has no number for. Nothing goes by
    /// them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.lowered.unknown
    }

    /// What it finds in `graph`, each of whose parts takes the rows as far
    /// as it can.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn spread<'q, G: Parted>(
        &'q self,
        graph: &'q G,
    ) -> Result<Found<'q, G>, Broken<G::Error>> {
        let plan = &self.lowered.plan;
        let mut run = Run::new(graph);
        let rows = Spread::new(graph, &self.asked)
            .steps(
                &mut run,
                Place::default(),
                &plan.steps,
                vec![Row::default()],
            )
            .await?;
        Ok(Found {
            run,
            columns: &plan.columns,
            rows,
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
    ) -> Result<Found<'q, G>, Broken<G::Error>> {
        Found::of(&self.lowered.plan, graph).await
    }
}

/// What a query found: rows that still hold vertices and edges.
#[derive(Debug)]
pub struct Found<'q, G> {
    run: Run<'q, G>,
    columns: &'q [(String, Slot)],
    rows: Vec<Row>,
}

impl<'q, G: Graph> Found<'q, G> {
    /// What `plan` finds in `graph`, all of which is read from here.
    pub(crate) async fn of(plan: &'q Plan, graph: &'q G) -> Result<Self, Broken<G::Error>> {
        let mut run = Run::new(graph);
        let rows = run.steps(&plan.steps, vec![Row::default()]).await?;
        Ok(Self {
            run,
            columns: &plan.columns,
            rows,
        })
    }

    /// What the query changed.
    pub(crate) fn changes(&self) -> Changes {
        self.run.changes()
    }

    /// It as an answer, the vertices that the query added where they are
    /// `placed`.
    pub(crate) async fn placed(
        &mut self,
        catalog: &Catalog,
        placed: &Placed,
    ) -> Result<Answered, Broken<G::Error>> {
        // Rows of no columns are nothing to return.
        let rows = if self.columns.is_empty() {
            &[]
        } else {
            self.rows.as_slice()
        };
        answer::answer(self.run.known(), self.columns, rows, (catalog, placed)).await
    }

    /// It as an answer, the graph shown by the names in `catalog`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn answer(&mut self, catalog: &Catalog) -> Result<Answered, Broken<G::Error>> {
        self.placed(catalog, &Placed::new()).await
    }
}
