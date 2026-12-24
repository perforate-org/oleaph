//! A query that changes the graph, on its way from its text to what it
//! changes.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::Found;
use super::answer::Answered;
use crate::catalog::Catalog;
use crate::parsed::{Parsed, Unfit};
use crate::plan::lower::{Lowered, Purpose};
use crate::run::Broken;
use crate::run::changed::Changes;
use crate::run::graph::Graph;

/// A query that may change the graph and can run.
///
/// It changes nothing by itself: it reads a graph that stays as it is, sees
/// its own changes on top of that, and says in the end what they come to.
#[derive(Debug)]
pub struct Edit {
    lowered: Lowered,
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
        let lowered = parsed.lowered(Purpose::Change(parsed.ending()), catalog, parameters)?;
        Ok(Self { lowered })
    }

    /// The names that it looks for and the catalog has no number for.
    /// Nothing goes by them, unless the catalog is an old one.
    #[must_use]
    pub fn unknown(&self) -> &[String] {
        &self.lowered.unknown
    }

    /// What it comes to over `graph`, all of which is read from here.
    ///
    /// # Errors
    ///
    /// [`Broken`]. It changes all that it says or nothing.
    pub async fn run<'q, G: Graph>(
        &'q self,
        graph: &'q G,
    ) -> Result<Edited<'q, G>, Broken<G::Error>> {
        let found = Found::of(&self.lowered.plan, graph).await?;
        Ok(Edited { found })
    }
}

/// What a query that ran would change, and what it found after that.
#[derive(Debug)]
pub struct Edited<'q, G> {
    found: Found<'q, G>,
}

impl<G: Graph> Edited<'_, G> {
    /// What is to be changed.
    #[must_use]
    pub fn changes(&self) -> Changes {
        self.found.changes()
    }

    /// What it found as an answer, the graph shown by the names in
    /// `catalog`. Each vertex of [`Changes::added`] that it returns goes by
    /// what `placed` has for it.
    ///
    /// # Errors
    ///
    /// [`Broken`]: with [`Fault::NoId`](crate::Fault::NoId) when `placed`
    /// lacks a vertex.
    pub async fn answer(
        &mut self,
        catalog: &Catalog,
        placed: &BTreeMap<GlobalVertexId, GlobalVertexId>,
    ) -> Result<Answered, Broken<G::Error>> {
        self.found.placed(catalog, placed).await
    }
}
