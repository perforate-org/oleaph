//! The edges between two nodes of one graph, and what they carry.

use lara_graph::low_level::{Edge, LowLevel, LowLevelMut, Width};
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Error, Graph, NodeId, ValueKind};

use crate::value::{EdgeType, EdgeValue};

/// The nodes an edge joins, and its label.
#[derive(Debug, Clone, Copy)]
pub(in crate::partitions) struct Joined {
    from: NodeId,
    label: EdgeLabel,
    to: NodeId,
}

impl Joined {
    /// `from` and `to`, by edges of `label` from the one to the other.
    pub(in crate::partitions) const fn new(from: NodeId, label: EdgeLabel, to: NodeId) -> Self {
        Self { from, label, to }
    }
}

/// Checks that an edge of `label` in `graph` may carry `value`, or none:
/// that those before it carry values of its type, or none either.
///
/// # Errors
///
/// How they differ, as lara-graph says.
pub(in crate::partitions) fn check_value<M: Memory>(
    graph: &Graph<M>,
    label: EdgeLabel,
    value: Option<&EdgeValue>,
) -> Result<(), Error> {
    check_type(graph, label, value.map(EdgeValue::value_type))
}

/// Checks that an edge of `label` in `graph` may carry a value of type `of`,
/// or none, as [`check_value`] does.
///
/// # Errors
///
/// As [`check_value`].
pub(in crate::partitions) fn check_type<M: Memory>(
    graph: &Graph<M>,
    label: EdgeLabel,
    of: Option<EdgeType>,
) -> Result<(), Error> {
    let (width, kind) = shape(of)?;
    LowLevel::new(graph).check_kind(label, width, kind)
}

/// Adds an edge that carries `value`, or none. When it fails for want of
/// room, the label may be left with the value's type.
pub(in crate::partitions) fn add<M: Memory>(
    graph: &mut Graph<M>,
    joined: Joined,
    value: Option<&EdgeValue>,
) -> Result<(), Error> {
    let Joined { from, label, to } = joined;
    let (width, kind) = shape(value.map(EdgeValue::value_type))?;
    let mut graph = LowLevelMut::new(graph);
    graph.declare_kind(label, width, kind)?;
    let bytes = bytes_of(value);
    graph.add_edge_with(from, to, label, bytes)
}

/// Adds each of `edges` as [`add`] does, all at once where they are many:
/// the places in `edges` of those the graph refused.
pub(in crate::partitions) fn add_all<M: Memory>(
    graph: &mut Graph<M>,
    edges: &[(Joined, Option<EdgeValue>)],
) -> Vec<usize> {
    let mut graph = LowLevelMut::new(graph);
    let mut refused = Vec::new();
    // Those of one label come one after another where they leave one vertex.
    let mut declared = None;
    let mut kept = Vec::with_capacity(edges.len());
    for (place, (joined, value)) in edges.iter().enumerate() {
        let of = (joined.label, value.as_ref().map(EdgeValue::value_type));
        if declared != Some(of) {
            let kind = shape(of.1);
            let kind = kind.and_then(|(width, kind)| graph.declare_kind(of.0, width, kind));
            declared = kind.is_ok().then_some(of);
        }
        if declared.is_none() {
            refused.push(place);
            continue;
        }
        let bytes = bytes_of(value.as_ref());
        kept.push((
            place,
            Edge::with(joined.from, joined.to, joined.label, bytes),
        ));
    }
    let (places, kept): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
    if let Err(error) = graph.add_edges(&kept) {
        // Those before it are added, and none after it: these go one at a
        // time, as few of them may still have room.
        refused.extend(places.get(error.index()));
        let rest = places.iter().zip(&kept).skip(error.index()).skip(1);
        let full = rest.filter(|(_, edge)| graph.add_edges(std::slice::from_ref(edge)).is_err());
        refused.extend(full.map(|(place, _)| *place));
    }
    refused
}

/// Removes an edge for each of `values`, that carries it, or none; whether
/// there was one for each.
pub(in crate::partitions) fn remove<M: Memory>(
    graph: &mut Graph<M>,
    joined: Joined,
    values: &[Option<EdgeValue>],
) -> bool {
    let Joined { from, label, to } = joined;
    let mut graph = LowLevelMut::new(graph);
    if let [one] = values {
        let removed = graph.remove_edge_carrying(from, to, label, bytes_of(one.as_ref()));
        return removed.unwrap_or_default();
    }
    let bytes: Vec<&[u8]> = values
        .iter()
        .map(|value| bytes_of(value.as_ref()))
        .collect();
    let removed = graph.remove_edges_carrying(from, to, label, &bytes);
    removed.is_ok_and(|removed| usize::try_from(removed) == Ok(bytes.len()))
}

/// What each edge that joins them carries, the least first.
pub(in crate::partitions) fn values<M: Memory>(
    graph: &Graph<M>,
    joined: Joined,
) -> Vec<Option<EdgeValue>> {
    let Joined { from, label, to } = joined;
    let graph = LowLevel::new(graph);
    let mut bytes = Vec::new();
    let count = graph.edges_between(from, to, label, Direction::Outgoing, &mut bytes);
    let kind = graph.kind(label);
    let width = usize::from(graph.width(label).bytes());
    if width == 0 {
        return vec![None; count];
    }
    let mut values: Vec<_> = bytes
        .chunks_exact(width)
        .map(|value| EdgeValue::carried(kind, value))
        .collect();
    values.sort_unstable();
    values
}

/// The label of each of `node`'s edges, and which way they lie at it, each
/// pair once.
pub(in crate::partitions) fn kinds<M: Memory>(
    graph: &Graph<M>,
    node: NodeId,
) -> Vec<(EdgeLabel, Direction)> {
    let directions = [
        Direction::Outgoing,
        Direction::Incoming,
        Direction::Undirected,
    ];
    directions
        .into_iter()
        .flat_map(|direction| {
            let labels = graph.edge_labels(node, direction).into_iter();
            labels.map(move |label| (label, direction))
        })
        .collect()
}

/// What `each` makes of the node at the other end of each of `node`'s edges
/// of `label` in `direction` and of what the edge carries, in `graph`'s
/// order; or the first error it makes.
pub(in crate::partitions) fn directed<M: Memory, T, E>(
    graph: &Graph<M>,
    node: NodeId,
    label: EdgeLabel,
    direction: Direction,
    each: impl Fn(NodeId, Option<EdgeValue>) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let edges = usize::try_from(graph.degree(node, label, direction)).unwrap_or_default();
    let graph = LowLevel::new(graph);
    let kind = graph.kind(label);
    let mut found = Ok(Vec::with_capacity(edges));
    graph.visit_values(node, label, direction, |other, value| {
        if let Ok(made) = &mut found {
            match each(other, EdgeValue::carried(kind, value)) {
                Ok(one) => made.push(one),
                Err(error) => found = Err(error),
            }
        }
    });
    found
}

/// What an edge that carries `value`, or none, has in the graph.
fn bytes_of(value: Option<&EdgeValue>) -> &[u8] {
    value.map_or(&[][..], EdgeValue::bytes)
}

/// How wide values of type `of` are, and of what kind.
fn shape(of: Option<EdgeType>) -> Result<(Width, ValueKind), Error> {
    of.map_or(Ok((Width::none(), ValueKind::RawBytes)), |of| {
        let width = Width::new(of.width()).ok_or(Error::WrongWidth)?;
        Ok((width, of.kind()))
    })
}
