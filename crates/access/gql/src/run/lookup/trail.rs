//! Walks along edges, longer by one at a time.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::plan::{Along, Hop, Landing, Repeats, Walks};
use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};
use crate::run::facts::Facts;
use crate::run::graph::Graph;
use crate::run::{Broken, within_bounds};

/// A walk that a row takes.
pub(super) struct Taking<'r> {
    /// The row, and its place among those that set out.
    row: (usize, &'r Row),
    walk: Walk,
}

impl<'r> Taking<'r> {
    /// Those of `starts` that are still where they set out from.
    pub(super) fn begun<'s>(
        starts: &'s [(&'r Row, GlobalVertexId)],
    ) -> impl Iterator<Item = Self> + use<'s, 'r> {
        starts.iter().enumerate().map(|(nth, (row, start))| Self {
            row: (nth, row),
            walk: Walk::at(*start),
        })
    }

    /// The row, which is the so manieth, and its walk.
    pub(super) const fn parts(&self) -> ((usize, &'r Row), &Walk) {
        (self.row, &self.walk)
    }
}

/// The walks of `many` that go on from `starts`.
pub(super) async fn walks<'r, G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    many: &Walks,
    starts: Vec<Taking<'r>>,
) -> Result<Vec<Taking<'r>>, Broken<G::Error>> {
    let mut found = Vec::new();
    let mut ahead = starts;
    let mut length = 0;
    while !ahead.is_empty() {
        let further = if many.most.is_none_or(|most| length < most) {
            longer((graph, facts), hop, many.edges, &ahead).await?
        } else {
            Vec::new()
        };
        if length >= many.least {
            found.append(&mut ahead);
        }
        found = within_bounds(found)?;
        ahead = further;
        length = length.saturating_add(1);
    }
    Ok(found)
}

/// `walks`, each longer by every edge that `hop` takes from its end, but
/// for those it took if they are not to come again.
pub(super) async fn longer<'r, G: Graph>(
    (graph, facts): (&G, &Facts),
    hop: &Hop,
    repeats: Repeats,
    walks: &[Taking<'r>],
) -> Result<Vec<Taking<'r>>, Broken<G::Error>> {
    let ends: BTreeSet<_> = walks.iter().map(|taking| taking.walk.end()).collect();
    let edges = facts.edges(graph, &ends, hop.along, &hop.taken).await?;
    let mut longer = Vec::new();
    for Taking { row, walk } in walks {
        let ahead = edges.get(&walk.end()).into_iter().flatten();
        let is_open = |edge| repeats == Repeats::Kept || walk.edges().all(|taken| taken != edge);
        longer.extend(ahead.filter(|edge| is_open(**edge)).map(|edge| Taking {
            row: *row,
            walk: walk.along(*edge),
        }));
        longer = within_bounds(longer)?;
    }
    Ok(longer)
}

/// `row` once `hop` took `walk`, one of `many`, from it; `None` when that is
/// not what the row wants.
pub(super) fn walked(hop: &Hop, many: &Walks, row: &Row, walk: &Walk) -> Option<Row> {
    let node = || Held::from(Element::Node(walk.end()));
    let edges = || {
        let edges = walk.edges();
        let edges = edges.map(|edge| Element::Edge(edge).into_value());
        Held::from(Value::List(edges.collect()))
    };
    let is_there = is_met(row, hop.to, node) && hop.edge.is_none_or(|to| is_met(row, to, edges));
    if !is_there {
        return None;
    }
    let nodes = || {
        let vertices = walk.vertices();
        vertices.map(|vertex| Element::Node(vertex).into_value())
    };
    let near = || Value::List(nodes().take(walk.len()).collect());
    let far = || Value::List(nodes().skip(1).collect());
    let to = hop.to.filled().map(|slot| (slot, node()));
    let taken = hop.edge.and_then(Landing::filled);
    let values = [
        to,
        taken.map(|slot| (slot, edges())),
        many.near.map(|slot| (slot, near().into())),
        many.far.map(|slot| (slot, far().into())),
        many.walk
            .map(|slot| (slot, Element::Walk(Arc::new(walk.clone())).into())),
    ];
    Some(row.with(values.into_iter().flatten()))
}

/// Whether `row` may have `value` where `landing` says: it has that there, or
/// nothing yet.
pub(super) fn is_met(row: &Row, landing: Landing, held: impl FnOnce() -> Held) -> bool {
    match landing {
        Landing::Fill(_) => true,
        Landing::Meet(slot) => *row.held(slot) == held(),
    }
}

/// The ways to take `edge` along `along`: the vertex that each sets out from
/// and the one that it leads to. A loop is taken once.
pub(super) fn ways(
    along: Along,
    edge: Edge,
) -> impl Iterator<Item = (GlobalVertexId, GlobalVertexId)> {
    let (from, to) = (edge.from(), edge.to());
    let ways = match along {
        Along::Out => [Some((from, to)), None],
        Along::In => [None, Some((to, from))],
        Along::Either => [Some((from, to)), (to != from).then_some((to, from))],
        Along::Neither => [None, None],
    };
    ways.into_iter().flatten()
}
