//! Having go what has a label that no table is of any more.

use std::collections::BTreeSet;

use lara_graph::NodeLabel;
use oleaph_graph::{Ends, GlobalVertexId};
use oleaph_shares::Room;

use super::adapt::Part;
use super::{Doomed, Triggers, know};
use crate::catalog::Catalog;
use crate::catalog::table::rows::Discarded;
use crate::catalog::table::{Orphan, Rows};
use crate::plan::expr::Labels;
use crate::plan::{Along, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::change::reckon::Reckoner;
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::facts::changed::Changes;
use crate::run::facts::held::Want;
use crate::run::graph::Graph;

/// The labels of vertices that are [discarded](Catalog::discarded) in `catalog`.
fn discarded(catalog: &Catalog) -> BTreeSet<NodeLabel> {
    let all = catalog.discarded().map(Discarded::rows);
    let nodes = all.filter_map(|rows| match rows {
        Rows::Nodes(label) => Some(label),
        Rows::Edges(_) => None,
    });
    nodes.collect()
}

/// Those of `vertices` that have a label which is discarded in `catalog` and none
/// that is not, once they are `known`.
fn lost<'v, G: Graph>(
    known: &'v Known<'_, G>,
    gone: &'v BTreeSet<NodeLabel>,
    vertices: &'v [GlobalVertexId],
) -> impl Iterator<Item = GlobalVertexId> + 'v {
    let vertices = vertices.iter().copied();
    vertices.filter(|vertex| {
        let labels = known.facts().labels(*vertex).unwrap_or_default();
        !labels.is_empty() && labels.iter().all(|label| gone.contains(label))
    })
}

/// Has `known` know the labels of `vertices`.
async fn labeled<G: Graph>(
    known: &mut Known<'_, G>,
    vertices: &[GlobalVertexId],
) -> Result<(), Broken<G::Error>> {
    let (graph, facts) = known.parts();
    // What was written is not asked for: the graph does not have it like that.
    let unknown = vertices.iter().copied();
    let unknown = unknown.filter(|vertex| facts.labels(*vertex).is_none());
    let wants = unknown.map(Want::Vertex).collect();
    known.facts_mut().find(graph, wants).await
}

/// Whether an edge would be left behind by one of `vertices`, or of those that are
/// written or got an edge, once the labels of `going` are discarded in `catalog` as well: one that
/// goes with none of them, nor with what it is at.
pub(crate) async fn is_tied<G: Graph>(
    known: &mut Known<'_, G>,
    (catalog, going): (&Catalog, &BTreeSet<Rows>),
    vertices: &[GlobalVertexId],
) -> Result<bool, Broken<G::Error>> {
    let mut all = BTreeSet::new();
    let mut gone = discarded(catalog);
    for rows in going {
        if let Rows::Nodes(label) = rows {
            let _new = gone.insert(*label);
            all.extend(known.facts().vertices(Some(*label), vertices.to_vec()));
        }
    }
    all.extend(known.facts().changing().0);
    let such: Vec<_> = all.into_iter().collect();
    labeled(known, &such).await?;
    let lost = lost(known, &gone, &such).collect();
    let every = Taken::Fitting(Labels::Any);
    let (graph, facts) = known.parts();
    let edges = facts.edges(graph, &lost, Along::Either, &every).await?;
    let discarded = catalog.discarded().map(Discarded::rows);
    let discarded: BTreeSet<_> = discarded.chain(going.iter().copied()).collect();
    let stays = |edge: &Edge| {
        let of = edge.label();
        !discarded.contains(&Rows::Edges(of)) && facts.orphans(of) == Orphan::Holds
    };
    let (mut edges, _lease) = edges.all();
    Ok(edges.any(|edge| stays(&edge)))
}

/// The two ends of each edge of those of `vertices` which [`clear`] takes away by
/// `catalog`, whatever its label, by what `graph` has, which takes its memory of `room`
/// as it is read.
///
/// # Errors
///
/// [`Broken`].
pub async fn ends_at<G: Graph>(
    (graph, room): (&G, &Room),
    catalog: &Catalog,
    vertices: &[GlobalVertexId],
) -> Result<BTreeSet<Ends>, Broken<G::Error>> {
    let mut known = Known::with(graph, Facts::keeping(catalog).in_room(room));
    labeled(&mut known, vertices).await?;
    let lost = lost(&known, &discarded(catalog), vertices).collect();
    let every = Taken::Fitting(Labels::Any);
    let edges = known
        .facts()
        .edges(graph, &lost, Along::Either, &every)
        .await?;
    let (edges, _lease) = edges.all();
    Ok(edges.map(Edge::ends).collect())
}

/// What takes away each in `part` that is there for nothing but a label which is
/// discarded in `catalog`, by what `graph` has, which takes its memory of `room`.
///
/// That is all of the edges, and each vertex, with the edges it has, unless it has
/// another label. Then it loses those alone.
///
/// # Errors
///
/// [`Broken`].
pub async fn clear<G: Graph>(
    (graph, room): (&G, &Room),
    catalog: &Catalog,
    part: Part<'_>,
) -> Result<Changes, Broken<G::Error>> {
    let mut known = Known::with(graph, Facts::keeping(catalog).in_room(room));
    match part {
        Part::Nodes(vertices) => {
            labeled(&mut known, vertices).await?;
            let gone = discarded(catalog);
            let lost: BTreeSet<_> = lost(&known, &gone, vertices).collect();
            let others = vertices.iter().filter(|vertex| !lost.contains(vertex));
            let others: Vec<_> = others.copied().collect();
            know(&mut known, others.iter().copied().map(Owner::Node)).await?;
            let lost = Doomed::these(lost, BTreeSet::new());
            let _none = lost.delete(&mut known, Triggers::Rest).await?;
            for vertex in others {
                let labels = known.facts().labels(vertex).unwrap_or_default();
                if labels.iter().any(|label| gone.contains(label)) {
                    let kept = labels.iter().filter(|label| !gone.contains(label));
                    let kept = kept.copied().collect();
                    known.facts_mut().relabel(vertex, kept);
                }
            }
        }
        Part::Edges(ends) => {
            let ends = ends.iter().copied().collect();
            let edges = known.facts().between(graph, &ends).await?;
            let (edges, _lease) = edges.all();
            let lost = Doomed::these(BTreeSet::new(), edges.collect());
            let _none = lost.delete(&mut known, Triggers::Rest).await?;
        }
    }
    Ok(known.facts().changes(&Reckoner::default())?)
}
