//! Which of the vertices that a hop leads to have the edges that hops after it
//! want of them, for all rows of a batch.
//!
//! As for the rows one by one, the neighbors of the other ends of those edges
//! are read, where these are few for the places that the rows are led to.

use lara_graph::EdgeLabel;
use oleaph_graph::GlobalVertexId;
use oleaph_shares::Lease;

use super::column::Batch;
use super::nodes::Nodes;
use super::sides::{Sides, degrees};
use crate::plan::{Along, Hop};
use crate::run::graph::{Distance, Graph};
use crate::run::lookup::MOST_FOR_EACH;

/// Where the rows of a batch may be led to, as far as it is known.
pub(super) struct Closed<'r> {
    each: Vec<Neighbors<'r>>,
    /// What they take, for as long as they are held.
    lease: Lease,
}

/// What rows are led to only as a neighbor of the vertex that they have.
struct Neighbors<'r> {
    nodes: &'r Nodes,
    /// Those of each of the distinct ones, ascending, where they were read.
    each: Vec<Option<Vec<GlobalVertexId>>>,
}

impl<'r> Closed<'r> {
    /// Where `hop` may lead `rows`, each of which it leads to as many places as
    /// `places` says. What is not worth its reading, or has no room in what `lease`
    /// is of, is not known.
    pub(super) async fn of<G: Graph>(
        (graph, lease): (&G, Lease),
        hop: &Hop,
        (rows, places): (&'r Batch, impl Fn(usize) -> usize + Send + Sync),
    ) -> Result<Self, G::Error> {
        let mut closed = Self {
            each: Vec::new(),
            lease,
        };
        // From afar, a look at how many edges there are costs a trip.
        if matches!(G::DISTANCE, Distance::Far) {
            return Ok(closed);
        }
        for closing in &hop.closing {
            let Some(nodes) = rows.nodes(closing.with) else {
                continue;
            };
            let taken = (closing.label, closing.along);
            let source = (graph, closed.lease.beside());
            let each = neighbors(source, (nodes, &places), taken).await?;
            let Some(each) = each else {
                continue;
            };
            let ends = each
                .iter()
                .flatten()
                .map(|ends| size_of_val(ends.as_slice()));
            let bytes = ends.fold(0, usize::saturating_add);
            if closed.lease.add(bytes).is_ok() {
                closed.each.push(Neighbors { nodes, each });
            }
        }
        Ok(closed)
    }

    /// Whether the row at `row` may be led to `end`.
    pub(super) fn has(&self, row: usize, end: GlobalVertexId) -> bool {
        self.each.iter().all(|neighbors| {
            let each = neighbors.each.get(neighbors.nodes.distinct().place(row));
            let ends = each.and_then(Option::as_ref);
            ends.is_none_or(|ends| ends.binary_search(&end).is_ok())
        })
    }
}

/// The neighbors of those of `nodes` that have few edges, of those `taken`, for
/// the places that their rows are led to.
async fn neighbors<G: Graph>(
    (graph, lease): (&G, Lease),
    (nodes, places): (&Nodes, &(impl Fn(usize) -> usize + Send + Sync)),
    taken: (EdgeLabel, Along),
) -> Result<Option<Vec<Option<Vec<GlobalVertexId>>>>, G::Error> {
    let distinct = nodes.distinct();
    let mut most = vec![0_usize; distinct.len()];
    for row in 0..nodes.each().len() {
        if let Some(sum) = most.get_mut(distinct.place(row)) {
            *sum = sum.saturating_add(places(row).saturating_mul(MOST_FOR_EACH));
        }
    }
    let Some(degrees) = degrees(graph, distinct.vertices(), taken).await? else {
        return Ok(None);
    };
    let are_few = degrees.into_iter().zip(most);
    let are_few =
        are_few.map(|(degree, worth)| usize::try_from(degree).is_ok_and(|all| all <= worth));
    let are_few: Vec<_> = are_few.collect();
    let few = distinct.vertices().iter().zip(&are_few);
    let few = few.filter(|(_, is_few)| **is_few);
    let few: Vec<_> = few.map(|(vertex, _)| *vertex).collect();
    let Some(sides) = Sides::of((graph, lease), &few, taken).await? else {
        return Ok(None);
    };
    let mut read = few.into_iter().enumerate().map(|at| {
        let mut ends: Vec<_> = sides.from(at).collect();
        ends.sort_unstable();
        ends
    });
    let each = are_few.into_iter();
    let each = each.map(|is_read| if is_read { read.next() } else { None });
    Ok(Some(each.collect()))
}
