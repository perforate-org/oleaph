//! A query that changes the graph, on its way from its text to what it
//! changes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::Found;
use super::heading::heading;
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::parsed::defining::views::triggers::series::{Doing, done};
use crate::parsed::prepared::Prepared;
use crate::parsed::{Parsed, Unfit};
use crate::plan::change::Drawing;
use crate::plan::given::Given;
use crate::plan::lower::{Ending, Purpose};
use crate::run::graph::Graph;
use crate::run::{Broken, Run};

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

    /// What its parameters are.
    pub(super) fn given(&self) -> Given {
        self.given.clone()
    }

    /// What it does to the tables of `catalog`, be there rows that it does that to or none.
    pub(super) fn doings(&self, catalog: &Catalog) -> Vec<Doing> {
        done(&self.parsed, catalog)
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
