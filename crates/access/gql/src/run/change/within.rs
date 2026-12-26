//! Having what a graph has, and what was changed of it so far, keep to what is
//! declared between two edits.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_graph::GlobalVertexId;

use super::adapt::adapt_all;
use super::know;
use crate::catalog::Catalog;
use crate::catalog::index::{Carriers, IndexId};
use crate::catalog::table::Rows;
use crate::catalog::table::preset::Sequence;
use crate::plan::{Along, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::facts::Read;
use crate::run::graph::Graph;
use crate::run::known::Known;
use crate::run::{Broken, is_within_bounds, lookup};

/// Where that may be which has a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Whereabouts {
    /// Anywhere in the graph.
    Graph,
    /// Only among what was written: the graph has not heard of the label.
    Written,
}

/// Has each row of the table of `rows` in `catalog` keep to it: the greatest
/// number that one has already, by what numbers them.
pub(crate) async fn adapted<G: Graph>(
    known: &mut Known<'_, G>,
    (catalog, rows): (&Catalog, Rows),
    extent: Whereabouts,
) -> Result<BTreeMap<Sequence, i64>, Broken<G::Error>> {
    let owners = owners(known, rows.carriers(), extent).await?;
    adapt_all(known, (catalog, rows), &owners).await
}

/// Has index `id` of `carriers`, which the graph has not heard of, have its
/// entries.
pub(crate) async fn filled<G: Graph>(
    known: &mut Known<'_, G>,
    (id, carriers): (IndexId, Carriers),
    extent: Whereabouts,
) -> Result<(), Broken<G::Error>> {
    let owners = owners(known, carriers, extent).await?;
    known.facts_mut().fill(id, owners);
    Ok(())
}

/// Whether anything has the label of `rows`.
pub(crate) async fn is_any<G: Graph>(
    known: &mut Known<'_, G>,
    rows: Rows,
    extent: Whereabouts,
) -> Result<bool, Broken<G::Error>> {
    let any = match rows {
        Rows::Nodes(label) => !vertices(known, label, extent).await?.is_empty(),
        Rows::Edges(label) => !edges(known, label, extent).await?.is_empty(),
    };
    Ok(any)
}

/// All that is of `carriers`, all of it known.
async fn owners<G: Graph>(
    known: &mut Known<'_, G>,
    carriers: Carriers,
    extent: Whereabouts,
) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
    match carriers {
        Carriers::Nodes(label) => {
            let vertices = vertices(known, label, extent).await?;
            let (graph, facts) = known.parts();
            let read = Read::of(graph, facts.unindexed(&vertices)).await?;
            known.facts_mut().learn(read)?;
            Ok(vertices.into_iter().map(Owner::Node).collect())
        }
        Carriers::Edges(label) | Carriers::EdgesAt(_, label) => {
            let edges = edges(known, label, extent).await?;
            know(known, &edges).await?;
            Ok(edges.into_iter().map(Owner::Edge).collect())
        }
    }
}

/// The vertices that carry `label`.
async fn vertices<G: Graph>(
    known: &mut Known<'_, G>,
    label: NodeLabel,
    extent: Whereabouts,
) -> Result<BTreeSet<GlobalVertexId>, Broken<G::Error>> {
    let vertices = match extent {
        Whereabouts::Graph => lookup::vertices(known, Some(label)).await?,
        Whereabouts::Written => known.facts().vertices(Some(label), Vec::new()),
    };
    bounded(vertices.into_iter().collect())
}

/// The edges of `label`.
async fn edges<G: Graph>(
    known: &mut Known<'_, G>,
    label: EdgeLabel,
    extent: Whereabouts,
) -> Result<BTreeSet<Edge>, Broken<G::Error>> {
    if extent == Whereabouts::Written {
        return bounded(known.facts().own_edges(label));
    }
    let vertices = lookup::vertices(known, None).await?.into_iter().collect();
    let (graph, facts) = known.parts();
    let taken = Taken::Of(label);
    let edges = facts.edges(graph, &vertices, Along::Out, &taken).await?;
    bounded(edges.into_values().flatten().collect())
}

/// `all`, unless there are too many.
fn bounded<T: Ord, E>(all: BTreeSet<T>) -> Result<BTreeSet<T>, Broken<E>> {
    if is_within_bounds(all.len()) {
        Ok(all)
    } else {
        Err(Broken::TooMany)
    }
}
