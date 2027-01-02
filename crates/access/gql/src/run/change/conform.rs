//! Holding what an edit leaves against what is declared of the graph.
//!
//! It is done when the edit is over, so that the order of its steps does not
//! matter: a vertex may be made without a value that a later step gives it.

use std::collections::BTreeSet;

use super::meet::meet;
use super::{Owner, Triggers, know, remove};
use crate::catalog::table::rules::{self, Breach};
use crate::catalog::table::{Orphan, Tables};
use crate::plan::expr::Labels;
use crate::plan::{Along, Taken};
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::change::reckon::Reckoner;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// Takes away the edges that go with an end that left its table, and refuses
/// what else does not keep to a table, of all that was written since the
/// last time.
pub(in crate::run) async fn conform<G: Graph>(
    known: &mut Known<'_, G>,
) -> Result<(), Broken<G::Error>> {
    let stripped = known.facts().adrift();
    if !stripped.is_empty() {
        let (graph, held) = known.parts();
        let every = Taken::Fitting(Labels::Any);
        let beside = held.edges(graph, &stripped, Along::Either, &every).await?;
        let (beside, _lease) = beside.all();
        let beside: BTreeSet<_> = beside.collect();
        let orphans = known.settle(|sight| orphans(sight, &beside)).await?;
        know(known, orphans.iter().copied().map(Owner::Edge)).await?;
        for edge in orphans {
            remove(known.facts_mut(), Owner::Edge(edge), Triggers::Fire);
        }
    }
    known.facts().keep().map_err(Fault::from)?;
    meet(&Reckoner::default(), known.facts().doubted())?;
    let added = known.facts_mut().added();
    let keeps = |sight: &Sight<'_>| {
        // Every edge has its turn, also after one that seems not to join: all
        // that is not known yet is then read at once.
        let mut kept = Ok(());
        let going = sight.facts().going();
        for edge in &added {
            let joined = joins(sight, *edge).and_then(|joined| Ok(joined?));
            let stayed = going.map_or(Ok(()), |going| stays(sight, going, *edge));
            kept = kept.and(joined).and(stayed);
        }
        kept
    };
    known.settle(keeps).await
}

/// Those of `edges` that go because an end of them is not in its table any
/// more, unless one is to stay.
fn orphans(sight: &Sight<'_>, edges: &BTreeSet<Edge>) -> Result<BTreeSet<Edge>, Fault> {
    let mut orphans = BTreeSet::new();
    for edge in edges {
        if let Err(breach) = joins(sight, *edge)? {
            if sight.facts().orphans(edge.label()) == Orphan::Holds {
                return Err(breach.into());
            }
            let _new = orphans.insert(*edge);
        }
    }
    Ok(orphans)
}

/// Nothing, unless an end of `edge` is there for nothing but tables that are on
/// their way out: whoever drops one may have looked already whether something is in
/// the way.
fn stays(sight: &Sight<'_>, going: &Tables, edge: Edge) -> Result<(), Fault> {
    let ends = [sight.labels(edge.from())?, sight.labels(edge.to())?];
    for labels in ends {
        rules::stays(going, labels)?;
    }
    Ok(())
}

/// Whether `edge` goes between vertices that it may go between.
pub(super) fn joins(sight: &Sight<'_>, edge: Edge) -> Result<Result<(), Breach>, Fault> {
    let facts = sight.facts();
    if !facts.is_declared(edge.label()) {
        return Ok(Ok(()));
    }
    let ends = (sight.labels(edge.from())?, sight.labels(edge.to())?);
    Ok(facts.joins(edge.label(), ends))
}
