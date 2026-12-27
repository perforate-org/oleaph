//! What a vertex has of its own, its labels and its properties, in its
//! partition's graph.
//!
//! The graph keeps each property one past its number, as the first is the
//! one of ghosts; the last number has no place there, and is reserved.

use lara_graph::low_level::{LowLevel, LowLevelMut};
use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeLabel};

use crate::id::{GlobalVertexId, Vgp};
use crate::partitions::removal::Lost;
use crate::partitions::{Applied, Error, GHOST, Labeled, Removed, is_vertex};
use crate::value::{AnyProperty, PropertyType, PropertyValue};

/// Gives `vertex` of `graph` `value` under `property`. When it fails for want of
/// room, the property may be left with the value's type.
pub(super) fn set_property<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
    value: PropertyValue,
) -> Result<Applied, Error> {
    let was = property_of(graph, vertex, property)?;
    let (kept, of) = (kept_as(property)?, value.value_type());
    let mut graph = LowLevelMut::new(graph);
    graph
        .declare_column_kind(kept, of.width(), of.kind())
        .and_then(|()| graph.set_node_value(vertex.node(), kept, value.bytes()))
        .map_err(within(vertex.vgp()))?;
    Ok(Applied::Valued(was))
}

/// Takes away what `vertex` of `graph` has under `property`, whose values are
/// read as `of`.
pub(super) fn remove_property<M: Memory>(
    graph: &mut Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
    of: PropertyType,
) -> Result<Applied, Error> {
    let was = property_of(graph, vertex, property)?;
    if let Some(was) = was {
        if !was.value_type().reads_as(of) {
            return Err(within(vertex.vgp())(lara_graph::Error::WrongKind));
        }
        let _had: bool = LowLevelMut::new(graph)
            .clear_node_value(vertex.node(), kept_as(property)?)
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

/// What the graph keeps `property` of vertices as.
pub(super) fn kept_as(property: AnyProperty) -> Result<AnyProperty, Error> {
    let past = property.id().checked_add(1);
    past.map(AnyProperty::new).ok_or(Error::ReservedProperty)
}

/// What `vertex` of `graph`, its partition's, has under `property`: what
/// [`Partitions::property`] reads, from the graph alone.
pub(super) fn property_of<M: Memory>(
    graph: &Graph<M>,
    vertex: GlobalVertexId,
    property: AnyProperty,
) -> Result<Option<PropertyValue>, Error> {
    let kept = kept_as(property)?;
    is_vertex(graph, vertex)?;
    let of = type_of(LowLevel::new(graph), kept);
    of.map_or(Ok(None), |of| value_of(graph, vertex, kept, of))
}

/// The properties that a graph keeps something under, or ever did, and the
/// types of what it keeps, by the numbers of the properties, ascending.
pub(super) struct Columns(Vec<(AnyProperty, PropertyType)>);

impl Columns {
    /// Those of `graph`.
    pub(super) fn of<M: Memory>(graph: &Graph<M>) -> Self {
        let graph = LowLevel::new(graph);
        // The one of ghosts comes before the first.
        let numbers = graph.columns().filter_map(|kept| kept.checked_sub(1));
        let columns = numbers.filter_map(|number| {
            let property = AnyProperty::new(number);
            Some((property, type_of(graph, kept_as(property).ok()?)?))
        });
        Self(columns.collect())
    }

    /// What `vertex` of `graph`, which these are of, has under each that it has
    /// something under.
    pub(super) fn values<M: Memory>(
        &self,
        graph: &Graph<M>,
        vertex: GlobalVertexId,
    ) -> Result<Vec<(AnyProperty, PropertyValue)>, Error> {
        is_vertex(graph, vertex)?;
        let values = self.0.iter().filter_map(|(property, of)| {
            let value = kept_as(*property).and_then(|kept| value_of(graph, vertex, kept, *of));
            Some(value.transpose()?.map(|value| (*property, value)))
        });
        values.collect()
    }
}

/// The type of what `graph` keeps as `kept`, if it ever kept anything as that.
fn type_of<M: Memory>(graph: LowLevel<'_, M>, kept: AnyProperty) -> Option<PropertyType> {
    let width = graph.column_width(kept)?;
    PropertyType::sized(graph.column_kind(kept), usize::from(width)).ok()
}

/// What `vertex` of `graph` has as `kept`, whose values are `of` a type.
fn value_of<M: Memory>(
    graph: &Graph<M>,
    vertex: GlobalVertexId,
    kept: AnyProperty,
    of: PropertyType,
) -> Result<Option<PropertyValue>, Error> {
    let mut value = PropertyValue::zero(of);
    let has = LowLevel::new(graph)
        .node_value(vertex.node(), kept, value.bytes_mut())
        .map_err(within(vertex.vgp()))?;
    Ok(has.then_some(value))
}

/// All that `vertex` of `graph` has of its own, and the vertex itself last.
pub(super) fn all<M: Memory>(graph: &Graph<M>, vertex: GlobalVertexId) -> Result<Vec<Lost>, Error> {
    let labels = node_labels(graph, vertex)?;
    let values = Columns::of(graph).values(graph, vertex)?.into_iter();
    let values = values.map(|(property, value)| Lost::Value(property, value));
    let all = labels.into_iter().map(Lost::Label).chain(values);
    Ok(all.chain([Lost::Vertex]).collect())
}

/// An error of the graph of partition `vgp`.
const fn within(vgp: Vgp) -> impl Fn(lara_graph::Error) -> Error {
    move |source| Error::Graph { vgp, source }
}
