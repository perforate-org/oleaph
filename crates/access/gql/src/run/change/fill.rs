//! What a graph has for an index that is being built.

use std::collections::BTreeSet;

use oleaph_graph::GlobalVertexId;
use oleaph_shares::Room;

use crate::catalog::Catalog;
use crate::catalog::index::entry::{Place, Seen};
use crate::catalog::index::{Building, Carriers, Indexes};
use crate::catalog::layout::Numbered;
use crate::plan::{Along, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::change::reckon::Reckoner;
use crate::run::facts::Facts;
use crate::run::facts::changed::Changes;
use crate::run::facts::held::Want;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// The entries that `seen` is to have in all of `indexes`.
///
/// # Errors
///
/// [`Fault::Unordered`], and any other that something computed of it comes to.
pub fn places(indexes: &Indexes, seen: Seen<'_>) -> Result<Vec<Place>, Fault> {
    let upkeep = indexes.upkeep([None, Some(seen)], &Reckoner::default());
    upkeep.map(|upkeep| upkeep.gained)
}

/// The changes that give each of `vertices` the entry that it is to have in
/// the index that is `building` by `catalog`, by what `graph` has.
///
/// What is read takes its memory of `room`. One that is not there any more gets no entry.
///
/// # Errors
///
/// [`Broken`]: with [`Fault::Unordered`] when a vertex has a value that the
/// index cannot tell of, and with [`Fault::Taken`] when two of them have one
/// that only one may.
pub async fn fill<G: Graph>(
    (graph, room): (&G, &Room),
    (catalog, building): (&Catalog, Building<'_>),
    vertices: &[GlobalVertexId],
) -> Result<Changes, Broken<G::Error>> {
    let wants = vertices.iter().flat_map(|vertex| {
        let record = Want::Record(Owner::Node(*vertex));
        [Want::Vertex(*vertex), record]
    });
    let wants: BTreeSet<_> = wants.collect();
    let mut facts = Facts::laid(catalog.layouts()).in_room(room);
    facts.find(graph, wants).await?;
    let reckoner = Reckoner::default();
    let mut gained = Vec::new();
    for vertex in vertices {
        let seen = facts
            .labels(*vertex)
            .zip(facts.record(Owner::Node(*vertex)));
        let seen = seen.map(|(labels, record)| Seen::Node(labels, record));
        let places = seen.map(|seen| building.places(seen, &reckoner));
        let places = places.transpose()?.into_iter().flatten();
        gained.extend(places.map(|place| (*vertex, place)));
    }
    Ok(Changes::filling(building.mark(), gained)?)
}

/// The changes that give each of `edges` the entry that it is to have in the
/// index that is `building` by `catalog`, as [`fill`] does for vertices.
///
/// # Errors
///
/// As [`fill`].
pub async fn fill_edges<G: Graph>(
    (graph, room): (&G, &Room),
    (catalog, building): (&Catalog, Building<'_>),
    edges: &[Numbered],
) -> Result<Changes, Broken<G::Error>> {
    let owner = |edge: &Numbered| Edge::new(edge.ends, edge.number);
    let wants = edges.iter().map(owner).map(Owner::Edge).map(Want::Record);
    let mut facts = Facts::laid(catalog.layouts()).in_room(room);
    facts.find(graph, wants.collect()).await?;
    let keeps = |edge: &Edge| {
        let record = facts.record(Owner::Edge(*edge));
        edge.packed().is_none() && record.is_some_and(|record| !record.is_empty())
    };
    // One that is gone keeps nothing, as one that lost its properties does,
    // and one that has them with it says nothing of being there.
    let doubted = edges.iter().map(owner).filter(|edge| !keeps(edge));
    let doubted = doubted.map(Edge::ends).collect();
    let there = facts.between(graph, &doubted).await?;
    let (there, _lease) = there.all();
    let there: BTreeSet<_> = there.collect();
    let reckoner = Reckoner::default();
    let mut entered = Vec::new();
    for edge in edges {
        let known = owner(edge);
        if !keeps(&known) && !there.contains(&known) {
            continue;
        }
        let seen = facts.record(Owner::Edge(known));
        let seen = seen.map(|record| Seen::Edge(known.label(), record));
        let places = seen.map(|seen| building.places(seen, &reckoner));
        let places = places.transpose()?.into_iter().flatten();
        entered.extend(places.map(|place| (*edge, place)));
    }
    Ok(Changes::entering(building.mark(), entered)?)
}

/// The edges with properties that are of `carriers` and leave `vertices`, by
/// what `graph` has, which takes its memory of `room` as it is read.
///
/// # Errors
///
/// [`Broken`].
pub async fn numbered_edges<G: Graph>(
    (graph, room): (&G, &Room),
    carriers: Carriers,
    vertices: &[GlobalVertexId],
) -> Result<Vec<Numbered>, Broken<G::Error>> {
    let Some(label) = carriers.edges() else {
        return Ok(Vec::new());
    };
    let vertices = vertices.iter().copied().collect();
    let taken = Taken::Of(label);
    let edges = Facts::default()
        .in_room(room)
        .edges(graph, &vertices, Along::Out, &taken)
        .await?;
    let (edges, _lease) = edges.all();
    Ok(edges.filter_map(Edge::told).collect())
}
