//! What a graph has for an index that is being built.

use std::collections::BTreeSet;

use oleaph_graph::GlobalVertexId;

use crate::catalog::Catalog;
use crate::catalog::index::entry::{Numbered, Seen};
use crate::catalog::index::{Carriers, IndexId};
use crate::plan::{Along, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::changed::Changes;
use crate::run::facts::{Facts, Read, Want};
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// The changes that give each of `vertices` the entry that it is to have in
/// index `id` of `catalog`, which is being built, by what `graph` has. One
/// that is not there any more gets none.
///
/// # Errors
///
/// [`Broken`]: with [`Fault::Unordered`] when a vertex has a value that the
/// index cannot tell of, and with [`Fault::Taken`] when two of them have one
/// that only one may.
pub async fn fill<G: Graph>(
    graph: &G,
    (catalog, id): (&Catalog, IndexId),
    vertices: &[GlobalVertexId],
) -> Result<Changes, Broken<G::Error>> {
    let indexes = catalog.indexes().clone();
    let wants = vertices.iter().flat_map(|vertex| {
        let record = Want::Record(Owner::Node(*vertex));
        [Want::Vertex(*vertex), record]
    });
    let wants: BTreeSet<_> = wants.collect();
    let mut facts = Facts::default();
    facts.learn(Read::of(graph, wants).await?)?;
    let mut gained = Vec::new();
    for vertex in vertices {
        let seen = facts
            .labels(*vertex)
            .zip(facts.record(Owner::Node(*vertex)));
        let seen = seen.map(|(labels, record)| Seen::Node(labels, record));
        let place = seen.map(|seen| indexes.place(id, seen)).transpose();
        let place = place.map_err(Fault::from)?.flatten();
        gained.extend(place.map(|place| (*vertex, place)));
    }
    Ok(Changes::filling(&indexes, gained)?)
}

/// The changes that give each of `edges` the entry that it is to have in index
/// `id` of `catalog`, as [`fill`] does for vertices.
///
/// # Errors
///
/// As [`fill`].
pub async fn fill_edges<G: Graph>(
    graph: &G,
    (catalog, id): (&Catalog, IndexId),
    edges: &[Numbered],
) -> Result<Changes, Broken<G::Error>> {
    let indexes = catalog.indexes();
    let owner = |edge: &Numbered| Edge::new(edge.ends, edge.number);
    let wants = edges.iter().map(owner).map(Owner::Edge).map(Want::Record);
    let mut facts = Facts::default();
    facts.learn(Read::of(graph, wants.collect()).await?)?;
    let keeps = |edge: &Edge| {
        let record = facts.record(Owner::Edge(*edge));
        record.is_some_and(|record| !record.is_empty())
    };
    // One that is gone keeps nothing, as one that lost its properties does.
    let doubted = edges.iter().map(owner).filter(|edge| !keeps(edge));
    let doubted = doubted.map(Edge::ends).collect();
    let there = facts.between(graph, &doubted).await?;
    let there: BTreeSet<_> = there.into_values().flatten().collect();
    let mut entered = Vec::new();
    for edge in edges {
        let known = owner(edge);
        if !keeps(&known) && !there.contains(&known) {
            continue;
        }
        let seen = facts.record(Owner::Edge(known));
        let seen = seen.map(|record| Seen::Edge(known.label(), record));
        let place = seen.map(|seen| indexes.place(id, seen)).transpose();
        let place = place.map_err(Fault::from)?.flatten();
        entered.extend(place.map(|place| (*edge, place)));
    }
    Ok(Changes::entering(indexes, entered)?)
}

/// The edges with properties that are of `carriers` and leave `vertices`, by
/// what `graph` has.
///
/// # Errors
///
/// [`Broken`].
pub async fn numbered_edges<G: Graph>(
    graph: &G,
    carriers: Carriers,
    vertices: &[GlobalVertexId],
) -> Result<Vec<Numbered>, Broken<G::Error>> {
    let Some(label) = carriers.edges() else {
        return Ok(Vec::new());
    };
    let vertices = vertices.iter().copied().collect();
    let taken = Taken::Of(label);
    let edges = Facts::default()
        .edges(graph, &vertices, Along::Out, &taken)
        .await?;
    let numbered = edges.into_values().flatten().filter_map(|edge| {
        Some(Numbered {
            ends: edge.ends(),
            number: edge.number()?,
        })
    });
    Ok(numbered.collect())
}
