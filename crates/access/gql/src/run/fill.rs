//! What a graph has for an index that is being built.

use std::collections::BTreeSet;

use oleaph_graph::GlobalVertexId;

use super::Broken;
use super::changed::Changes;
use super::facts::{Facts, Read, Want};
use super::fault::Fault;
use super::graph::Graph;
use crate::catalog::Catalog;
use crate::catalog::index::IndexId;
use crate::row::element::Owner;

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
        let place = seen.map(|seen| indexes.place(id, seen)).transpose();
        let place = place.map_err(Fault::from)?.flatten();
        gained.extend(place.map(|place| (*vertex, place)));
    }
    Ok(Changes::filling(&indexes, gained)?)
}
