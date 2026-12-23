//! What a vertex has of its own, its labels and its properties, in its
//! partition's graph.

use lara_graph::low_level::{LowLevel, LowLevelMut};
use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeLabel};

use crate::id::{GlobalVertexId, Vgp};
use crate::partitions::{Applied, Error, GHOST, Labeled, Removed, STANDS_FOR, is_vertex};
use crate::value::{AnyProperty, PropertyValue, ValueType};

/// Gives `vertex` of `graph` `value` under `property`. When it fails for want of
/// room, the property may be left with the value's type.
pub(super) fn set_property<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
    value: PropertyValue,
) -> Result<Applied, Error> {
    let was = property_of(graph, vertex, property)?;
    let of = value.value_type();
    let mut graph = LowLevelMut::new(graph);
    graph
        .declare_column_kind(property, of.width(), of.kind())
        .and_then(|()| graph.set_node_value(vertex.node(), property, value.bytes()))
        .map_err(within(vertex.vgp()))?;
    Ok(Applied::Valued(was))
}

/// Takes away what `vertex` of `graph` has under `property`, whose values are
/// read as `of`.
pub(super) fn remove_property<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
    of: ValueType,
) -> Result<Applied, Error> {
    let was = property_of(graph, vertex, property)?;
    if let Some(was) = was {
        if !was.value_type().reads_as(of) {
            return Err(within(vertex.vgp())(lara_graph::Error::WrongKind));
        }
        let _had: bool = LowLevelMut::new(graph)
            .clear_node_value(vertex.node(), property)
            .map_err(within(vertex.vgp()))?;
    }
    Ok(Applied::Valued(was))
}

/// Gives `vertex` of `graph` `label`.
pub(super) fn add_node_label<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    label: NodeLabel,
) -> Result<Applied, Error> {
    is_vertex(graph, vertex)?;
    let new = graph
        .add_node_label(vertex.node(), unreserved(label)?)
        .map_err(within(vertex.vgp()))?;
    Ok(Applied::Labeled(if new {
        Labeled::New
    } else {
        Labeled::Already
    }))
}

/// Takes `label` away from `vertex` of `graph`.
pub(super) fn remove_node_label<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    label: NodeLabel,
) -> Result<Applied, Error> {
    is_vertex(graph, vertex)?;
    let had = graph
        .remove_node_label(vertex.node(), unreserved(label)?)
        .map_err(within(vertex.vgp()))?;
    Ok(Applied::Unlabeled(if had {
        Removed::Gone
    } else {
        Removed::Absent
    }))
}

/// The labels of `vertex` of `graph`, its partition's, ascending.
pub(super) fn node_labels<M: Memory>(
    graph: &Graph<M>,
    vertex: GlobalVertexId,
) -> Result<Vec<NodeLabel>, Error> {
    is_vertex(graph, vertex)?;
    graph
        .node_labels(vertex.node())
        .map_err(within(vertex.vgp()))
}

/// `label`, unless it is the one ghosts carry.
fn unreserved(label: NodeLabel) -> Result<NodeLabel, Error> {
    if label == GHOST {
        Err(Error::ReservedLabel)
    } else {
        Ok(label)
    }
}

/// What `vertex` of `graph`, its partition's, has under `property`: what
/// [`Partitions::property`] reads, from the graph alone.
pub(super) fn property_of<M: Memory>(
    graph: &Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
) -> Result<Option<PropertyValue>, Error> {
    if property.id() == STANDS_FOR.id() {
        return Err(Error::ReservedProperty);
    }
    is_vertex(graph, vertex)?;
    let graph = LowLevel::new(graph);
    let of = graph
        .column_width(property)
        .and_then(|width| ValueType::sized(graph.column_kind(property), usize::from(width)).ok());
    // Nothing was ever kept under it.
    let Some(of) = of else { return Ok(None) };
    let mut value = PropertyValue::zero(of);
    let has = graph
        .node_value(vertex.node(), property, value.bytes_mut())
        .map_err(within(vertex.vgp()))?;
    Ok(has.then_some(value))
}

/// An error of the graph of partition `vgp`.
const fn within(vgp: Vgp) -> impl Fn(lara_graph::Error) -> Error {
    move |source| Error::Graph { vgp, source }
}
