//! Having what a graph has, and what was changed of it so far, keep to what is
//! declared between two edits.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_graph::GlobalVertexId;

use super::adapt::{adapt_all, work_all};
use super::refer::follow;
use super::{Doomed, Triggers, know};
use crate::catalog::Catalog;
use crate::catalog::index::{Carriers, IndexId};
use crate::catalog::table::Rows;
use crate::catalog::table::alteration::{Alteration, Moving};
use crate::catalog::table::sequence::Sequence;
use crate::plan::change::Leaving;
use crate::plan::{Along, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::eval::known::Known;
use crate::run::facts::gathered::is_within_bounds;
use crate::run::graph::Graph;
use crate::run::{Broken, lookup};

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

/// Has each row of the table of `rows` have in a column what `altered` says of what it has
/// now, where it says anything. The table is still as it was.
pub(crate) async fn worked<G: Graph>(
    known: &mut Known<'_, G>,
    (rows, altered): (Rows, &Alteration),
    extent: Whereabouts,
) -> Result<(), Broken<G::Error>> {
    let owners = owners(known, rows.carriers(), extent).await?;
    work_all(known, (rows, altered), &owners).await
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

/// Goes by `catalog` from here on, which calls something otherwise: what rows have
/// in a column that is as `moving` says lies where it says, for each of them.
pub(crate) async fn recalled<G: Graph>(
    known: &mut Known<'_, G>,
    catalog: &Catalog,
    moving: Option<(Moving, Whereabouts)>,
) -> Result<(), Broken<G::Error>> {
    let Some((moving, extent)) = moving else {
        known.facts_mut().recall(catalog);
        return Ok(());
    };
    let owners = owners(known, moving.rows().carriers(), extent).await?;
    let facts = known.facts_mut();
    let moved = facts.moved(moving, owners)?;
    facts.recall(catalog);
    facts.settle_moved(moving, moved);
    Ok(())
}

/// Has everything go that has a label of one of `tables`, each with where that
/// may be. Nothing else is in need of any of it, but for what has another label
/// as well, and edges that are of no table, which go too or are in the way, as
/// `leaving` says.
pub(crate) async fn emptied<G: Graph>(
    known: &mut Known<'_, G>,
    tables: &BTreeMap<Rows, Whereabouts>,
    leaving: Leaving,
) -> Result<(), Broken<G::Error>> {
    let mut gone_edges = BTreeSet::new();
    let mut gone = BTreeSet::new();
    for (rows, extent) in tables {
        match rows {
            Rows::Nodes(label) => gone.extend(vertices(known, *label, *extent).await?),
            Rows::Edges(label) => gone_edges.extend(edges(known, *label, *extent).await?),
        }
    }
    let gone = Doomed::of_tables(bounded(gone)?, bounded(gone_edges)?, leaving);
    let _none = gone.delete(known, Triggers::Rest).await?;
    let is_emptied = |label: &NodeLabel| tables.contains_key(&Rows::Nodes(*label));
    known.facts_mut().unlearn_turned(is_emptied);
    follow(known).await
}

/// All that is of `carriers`, all of it known.
async fn owners<G: Graph>(
    known: &mut Known<'_, G>,
    carriers: Carriers,
    extent: Whereabouts,
) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
    let owners: BTreeSet<_> = match carriers {
        Carriers::Nodes(label) => {
            let vertices = vertices(known, label, extent).await?;
            vertices.into_iter().map(Owner::Node).collect()
        }
        Carriers::Edges(label) | Carriers::EdgesAt(_, label) => {
            let edges = edges(known, label, extent).await?;
            edges.into_iter().map(Owner::Edge).collect()
        }
    };
    know(known, owners.iter().copied()).await?;
    Ok(owners)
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
    let (edges, _lease) = edges.all();
    bounded(edges.collect())
}

/// `all`, unless there are too many.
fn bounded<T: Ord, E>(all: BTreeSet<T>) -> Result<BTreeSet<T>, Broken<E>> {
    if is_within_bounds(all.len()) {
        Ok(all)
    } else {
        Err(Broken::TooMany)
    }
}
