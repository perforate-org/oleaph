//! The edges between two nodes of one graph, and what they carry.

use lara_graph::low_level::{LowLevel, LowLevelMut, Width};
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Error, Graph, NodeId, ValueKind};

use crate::value::EdgeValue;

/// The nodes an edge joins, and its label.
#[derive(Debug, Clone, Copy)]
pub(super) struct Joined {
    from: NodeId,
    label: EdgeLabel,
    to: NodeId,
}

impl Joined {
    /// `from` and `to`, by edges of `label` from the one to the other.
    pub(super) const fn new(from: NodeId, label: EdgeLabel, to: NodeId) -> Self {
        Self { from, label, to }
    }
}

/// Whether an edge joins them.
pub(super) fn contains<M: Memory>(graph: &Graph<M>, joined: Joined) -> bool {
    let Joined { from, label, to } = joined;
    graph.contains_edge(from, to, label)
}

/// Checks that an edge of `label` in `graph` may carry `value`, or none:
/// that those before it carry values of its type, or none either.
///
/// # Errors
///
/// How they differ, as lara-graph says.
pub(super) fn check_value<M: Memory>(
    graph: &Graph<M>,
    label: EdgeLabel,
    value: Option<&EdgeValue>,
) -> Result<(), Error> {
    let (width, kind) = shape(value)?;
    LowLevel::new(graph).check_kind(label, width, kind)
}

/// Adds an edge that carries `value`, or none. When it fails for want of
/// room, the label may be left with the value's type.
pub(super) fn add<M: Memory>(
    graph: &mut Graph<M>,
    joined: Joined,
    value: Option<&EdgeValue>,
) -> Result<(), Error> {
    let Joined { from, label, to } = joined;
    let (width, kind) = shape(value)?;
    let mut graph = LowLevelMut::new(graph);
    graph.declare_kind(label, width, kind)?;
    let bytes = value.map_or(&[][..], EdgeValue::bytes);
    graph.add_edge_with(from, to, label, bytes)
}

/// Removes one edge that carries `value`, or none; whether there was one.
pub(super) fn remove<M: Memory>(
    graph: &mut Graph<M>,
    joined: Joined,
    value: Option<&EdgeValue>,
) -> bool {
    let Joined { from, label, to } = joined;
    let bytes = value.map_or(&[][..], EdgeValue::bytes);
    LowLevelMut::new(graph)
        .remove_edge_carrying(from, to, label, bytes)
        .unwrap_or_default()
}

/// What each edge that joins them carries, the least first.
pub(super) fn values<M: Memory>(graph: &Graph<M>, joined: Joined) -> Vec<Option<EdgeValue>> {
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
pub(super) fn kinds<M: Memory>(graph: &Graph<M>, node: NodeId) -> Vec<(EdgeLabel, Direction)> {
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

/// The node at the other end of each of `node`'s edges of `label` in
/// `direction`, with what the edge carries, in `graph`'s order.
pub(super) fn directed<M: Memory>(
    graph: &Graph<M>,
    node: NodeId,
    label: EdgeLabel,
    direction: Direction,
) -> Vec<(NodeId, Option<EdgeValue>)> {
    let graph = LowLevel::new(graph);
    let kind = graph.kind(label);
    let mut found = Vec::new();
    graph.visit_values(node, label, direction, |other, value| {
        found.push((other, EdgeValue::carried(kind, value)));
    });
    found
}

/// How wide `value` is, and of what kind.
fn shape(value: Option<&EdgeValue>) -> Result<(Width, ValueKind), Error> {
    value.map_or(Ok((Width::none(), ValueKind::RawBytes)), |value| {
        let of = value.value_type();
        let width = Width::new(of.width()).ok_or(Error::WrongWidth)?;
        Ok((width, of.kind()))
    })
}
