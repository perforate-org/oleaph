//! A query on its way from its text to its answer.

use std::collections::BTreeMap;

use leaph_gql::Value;

use crate::answer::{self, Answered};
use crate::catalog::Catalog;
use crate::parsed::{Parsed, Unfit};
use crate::plan::Slot;
use crate::plan::lower::Lowered;
use crate::row::Row;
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
        let lowered = parsed.lowered(catalog, parameters)?;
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
        let plan = &self.lowered.plan;
        let mut run = Run::new(graph);
        let rows = run.steps(&plan.steps, vec![Row::default()]).await?;
        Ok(Found {
            run,
            columns: &plan.columns,
            rows,
        })
    }
}

/// What a query found: rows that still hold vertices and edges.
#[derive(Debug)]
pub struct Found<'q, G> {
    run: Run<'q, G>,
    columns: &'q [(String, Slot)],
    rows: Vec<Row>,
}

impl<G: Graph> Found<'_, G> {
    /// It as an answer, the graph shown by the names in `catalog`.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn answer(&mut self, catalog: &Catalog) -> Result<Answered, Broken<G::Error>> {
        answer::answer(&mut self.run, self.columns, &self.rows, catalog).await
    }
}
