//! A query that changes the graph, on its way from its text to what it
//! changes.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::Found;
use super::answer::{Answered, Unplaced};
use super::heading::heading;
use crate::catalog::Catalog;
use crate::catalog::mark::Mark;
use crate::parsed::{Parsed, Unfit};
use crate::plan::column::ResultColumn;
use crate::plan::lower::{Lowered, Purpose};
use crate::run::changed::Changes;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};

/// A query that may change the graph and can run.
///
/// It changes nothing by itself: it reads a graph that stays as it is, sees
/// its own changes on top of that, and says in the end what they come to.
#[derive(Debug)]
pub struct Edit {
    lowered: Lowered,
    columns: Vec<ResultColumn>,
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
        let (lowered, columns) = parsed.answered(purpose, catalog, parameters)?;
        Ok(Self { lowered, columns })
    }

    /// The names that it looks for and the catalog has no number for.
    /// Nothing goes by them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.lowered.unknown
    }

    /// Whether it returns anything.
    #[must_use]
    pub const fn returns(&self) -> bool {
        !self.columns.is_empty()
    }

    /// The first vertex that it finds by its id, as far as that is known
    /// without the graph: near it is a good place to run.
    #[must_use]
    pub fn heading(&self) -> Option<GlobalVertexId> {
        heading(&self.lowered.plan.steps)
    }

    /// What it comes to after the edits of `draft`, all of whose graph is
    /// read from here.
    ///
    /// # Errors
    ///
    /// [`Broken`], with [`Fault::Breach`] when it leaves something that does
    /// not keep to the tables of the catalog. The edits before it are of no use then either: all of
    /// them are made or none.
    pub async fn run<'q, G: Graph>(
        &'q self,
        draft: Draft<'q, G>,
    ) -> Result<Edited<'q, G>, Broken<G::Error>> {
        let mut found = Found::of(&self.lowered.plan, &self.columns, draft.run).await?;
        found.conform().await?;
        Ok(Edited { found })
    }
}

/// A graph and what edits, one after another, would change of it: each sees
/// what those before it did.
#[derive(Debug)]
pub struct Draft<'q, G> {
    run: Run<'q, G>,
}

impl<'q, G: Graph> Draft<'q, G> {
    /// `graph`, of which nothing is changed. What is changed keeps the
    /// entries of the indexes in `catalog`, which the edits are to go by,
    /// and keeps to its tables.
    #[must_use]
    pub fn of(graph: &'q G, catalog: &Catalog) -> Self {
        Self {
            run: Run::changing(graph, catalog),
        }
    }
}

/// What an edit that ran found, and what it and those before it would change.
#[derive(Debug)]
pub struct Edited<'q, G> {
    found: Found<'q, G>,
}

impl<'q, G: Graph> Edited<'q, G> {
    /// What is to be changed by all the edits so far.
    ///
    /// # Errors
    ///
    /// [`Fault::Unordered`] when a vertex is to have a value that an index
    /// it belongs in cannot tell of, and [`Fault::Taken`] when two are to
    /// have one that only one may.
    pub fn changes(&self) -> Result<Changes, Fault> {
        self.found.changes()
    }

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
    pub fn into_draft(self) -> Draft<'q, G> {
        Draft {
            run: self.found.into_run(),
        }
    }
}
