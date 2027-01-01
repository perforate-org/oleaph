//! The graph as a query knows it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::Sight;
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::plan::expr::Expr;
use crate::plan::given::Given;
use crate::row::Row;
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::held::Read;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// The graph as of the moment of a query, and what the query has read of it
/// and changed.
#[derive(Debug)]
pub(crate) struct Known<'run, G> {
    graph: &'run G,
    facts: Facts,
}

impl<'run, G: Graph> Known<'run, G> {
    /// `graph`, of which nothing is known, whose edges have their properties
    /// with them as `layouts` say.
    pub(in crate::run) fn new(graph: &'run G, layouts: Layouts) -> Self {
        Self::with(graph, Facts::laid(layouts))
    }

    /// `graph`, of which `facts` are known.
    pub(in crate::run) const fn with(graph: &'run G, facts: Facts) -> Self {
        Self { graph, facts }
    }

    /// What is known.
    pub(crate) const fn facts(&self) -> &Facts {
        &self.facts
    }

    /// What is known, without where it is from.
    pub(in crate::run) fn into_facts(self) -> Facts {
        self.facts
    }

    /// What is known, to change it.
    pub(crate) const fn facts_mut(&mut self) -> &mut Facts {
        &mut self.facts
    }

    /// Takes note of a `mark` that a part of the graph has.
    pub(crate) fn meet(&mut self, mark: Option<Mark>) {
        self.facts.meet(mark);
    }

    /// Knows the `labels` of vertices and the `records` that a part of the
    /// graph told.
    pub(crate) fn hear(
        &mut self,
        labels: impl IntoIterator<Item = (GlobalVertexId, Vec<NodeLabel>)>,
        records: impl IntoIterator<Item = (Owner, Option<Vec<u8>>)>,
    ) -> Result<(), Broken<G::Error>> {
        self.facts.learn(Read::told(labels, records))
    }

    /// Where to read, and what is known already.
    pub(in crate::run) const fn parts(&self) -> (&'run G, &Facts) {
        (self.graph, &self.facts)
    }

    /// Has each vertex that others go `into` get what only programs know of
    /// that these have and it lacks.
    pub(in crate::run) async fn hand_down(
        &mut self,
        into: &BTreeMap<GlobalVertexId, GlobalVertexId>,
    ) -> Result<(), Broken<G::Error>> {
        self.facts.hand_down(self.graph, into).await
    }

    /// Where to read, and what is known already, to add to it.
    pub(in crate::run) const fn parts_mut(&mut self) -> (&'run G, &mut Facts) {
        (self.graph, &mut self.facts)
    }

    /// What `work` makes of what is known, once all it looks at is: it is
    /// done again after each time that something had to be read for it.
    pub(crate) async fn settle<T: Send>(
        &mut self,
        work: impl Fn(&Sight<'_>) -> Result<T, Fault> + Send + Sync,
    ) -> Result<T, Broken<G::Error>> {
        let mut asked = BTreeSet::new();
        loop {
            let (done, missing) = {
                let sight = Sight::new(&self.facts);
                let done = work(&sight);
                (done, sight.into_missing())
            };
            if missing.is_empty() {
                return Ok(done?);
            }
            // What it made without them is nothing to go by, a fault too.
            drop(done);
            if asked.is_superset(&missing) {
                return Err(Broken::Lost);
            }
            asked.extend(missing.iter().copied());
            self.facts.find(self.graph, missing).await?;
        }
    }

    /// Those of `rows` for which each of `conditions` is true.
    pub(crate) async fn filter(
        &mut self,
        conditions: &[Expr],
        rows: Cow<'_, [Row]>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let are_so = self.each_is(conditions, &rows).await?;
        Ok(kept(rows, are_so))
    }

    /// Whether each of `conditions` is true for each of `rows`.
    pub(in crate::run) async fn each_is(
        &mut self,
        conditions: &[Expr],
        rows: &[Row],
    ) -> Result<Vec<bool>, Broken<G::Error>> {
        let are_so = self.settle(|sight| {
            let rows = rows.iter();
            rows.map(|row| sight.all(conditions, row)).collect()
        });
        are_so.await
    }

    /// What each of `exprs` is for each of `rows`.
    pub(in crate::run) async fn values(
        &mut self,
        exprs: &[Expr],
        rows: &[Row],
    ) -> Result<Vec<Vec<Value>>, Broken<G::Error>> {
        let values = self.settle(|sight| rows.iter().map(|row| sight.each(exprs, row)).collect());
        values.await
    }
}

/// Those of `rows` of which `are_kept` says so, copied only where others keep
/// them too.
pub(in crate::run) fn kept(rows: Cow<'_, [Row]>, are_kept: Vec<bool>) -> Vec<Row> {
    let mut are_kept = are_kept.into_iter();
    let mut is_kept = |_: &Row| are_kept.next().unwrap_or_default();
    match rows {
        Cow::Borrowed(rows) => rows.iter().filter(|row| is_kept(row)).cloned().collect(),
        Cow::Owned(rows) => rows.into_iter().filter(is_kept).collect(),
    }
}

/// What `expr` is for `row`, where the query's parameters are `given`, unless the
/// graph says it.
pub(crate) fn told(expr: &Expr, row: &Row, given: &Given) -> Option<Value> {
    let facts = Facts::default().for_given(given.clone());
    let sight = Sight::new(&facts);
    let value = sight.eval(expr, row).ok()?;
    sight.into_missing().is_empty().then_some(value)
}
