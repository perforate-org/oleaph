//! Which of the vertices that a hop leads to have the edges that hops after it
//! want of them.
//!
//! It is told from the other ends of those edges, of which few rows have
//! different ones: their neighbors are read once, not looked for at each of
//! the places that a row is led to.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_graph::{Degree, GlobalVertexId, Neighbors};

use crate::catalog::numbers::held_under;
use crate::plan::{Closing, Hop, Slot, Taken};
use crate::row::Row;
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::changed::is_new;
use crate::run::graph::{Distance, Graph};

/// How many edges of a vertex are read at most for each place that is looked
/// for among them. To look for one at the graph, once there is a row for it,
/// costs about as much as to read a few dozen.
const MOST_FOR_EACH: usize = 16;

/// Where rows may be led to.
#[derive(Debug, Default)]
pub(super) struct Closed {
    /// By the place of a vertex: the neighbors, ascending, of those in it that
    /// are known. The hop wants one of them.
    by: Vec<(Slot, BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>)>,
}

/// Where one row may be led to.
#[derive(Debug)]
pub(super) struct Ends<'c>(Vec<&'c [GlobalVertexId]>);

impl Closed {
    /// Where `hop` may lead `rows`, each here with the number of places it
    /// leads it to. Only what is worth its reading is known.
    pub(super) async fn of<G: Graph>(
        (graph, facts): (&G, &Facts),
        hop: &Hop,
        rows: impl Iterator<Item = (&Row, usize)> + Clone,
    ) -> Result<Self, Broken<G::Error>> {
        // From afar, a look at how many edges there are costs a trip.
        if matches!(G::DISTANCE, Distance::Far) {
            return Ok(Self::default());
        }
        let mut by = Vec::new();
        for closing in &hop.closing {
            let places = rows
                .clone()
                .filter_map(|(row, places)| Some((row.held(closing.with).vertex()?, places)));
            let worth = worth(graph, *closing, places).await;
            let taken = Taken::Of(closing.label);
            let edges = facts.edges(graph, &worth, closing.along, &taken).await?;
            let neighbors = edges
                .into_iter()
                .map(|(vertex, edges)| (vertex, others(vertex, &edges)));
            by.push((closing.with, neighbors.collect()));
        }
        Ok(Self { by })
    }

    /// Where `row` may be led to.
    pub(super) fn from(&self, row: &Row) -> Ends<'_> {
        let ends = self.by.iter().filter_map(|(with, neighbors)| {
            let with = row.held(*with).vertex()?;
            neighbors.get(&with).map(Vec::as_slice)
        });
        Ends(ends.collect())
    }
}

impl Ends<'_> {
    /// Whether `end` may be one, as far as it is known.
    pub(super) fn have(&self, end: GlobalVertexId) -> bool {
        self.0.iter().all(|ends| ends.binary_search(&end).is_ok())
    }
}

/// The other ends of `edges`, those of `vertex`, ascending. That of a loop is
/// the vertex itself.
fn others(vertex: GlobalVertexId, edges: &[Edge]) -> Vec<GlobalVertexId> {
    let ends = edges.iter().map(|edge| {
        if edge.from() == vertex {
            edge.to()
        } else {
            edge.from()
        }
    });
    let mut others: Vec<_> = ends.collect();
    others.sort_unstable();
    others
}

/// Those of the vertices in `places` whose edges that `closing` wants are few
/// for the places that each is there with.
async fn worth<G: Graph>(
    graph: &G,
    closing: Closing,
    places: impl Iterator<Item = (GlobalVertexId, usize)>,
) -> BTreeSet<GlobalVertexId> {
    // How many more edges each may have.
    let mut left: BTreeMap<_, usize> = BTreeMap::new();
    for (vertex, count) in places.filter(|(vertex, _)| is_read(graph, *vertex)) {
        let most = left.entry(vertex).or_default();
        *most = most.saturating_add(count.saturating_mul(MOST_FOR_EACH));
    }
    let sides = held_under(closing.label).flat_map(|label| {
        let directions = closing.along.directions().iter();
        directions.map(move |direction| (label, *direction))
    });
    let asks = sides.flat_map(|(label, direction)| {
        let of = move |vertex: &_| (*vertex, Neighbors::new(*vertex, label, direction));
        left.keys().map(of)
    });
    let (vertices, asks): (Vec<_>, Vec<_>) =
        asks.map(|(vertex, of)| (vertex, Degree::new(of))).unzip();
    // The rows are right without it: the hop that wants the edges looks for
    // them itself, and says what is wrong, if it still is.
    let Ok(degrees) = graph.read(&asks).await else {
        return BTreeSet::new();
    };
    for (vertex, found) in vertices.into_iter().zip(degrees) {
        let degree = found.ok().and_then(|degree| usize::try_from(degree).ok());
        let most = left.remove(&vertex);
        let rest = most.zip(degree).and_then(|(most, of)| most.checked_sub(of));
        left.extend(rest.map(|rest| (vertex, rest)));
    }
    left.into_keys().collect()
}

/// Whether the edges of `vertex` can be read from `graph`, as far as that is
/// told without a look.
fn is_read<G: Graph>(graph: &G, vertex: GlobalVertexId) -> bool {
    !is_new(vertex) && graph.has(vertex.vgp())
}
