//! What a vertex has of its own, its labels and its properties, in its
//! tract's graph.
//!
//! The graph keeps each property one past its number, as the first says
//! which vertex a node is; the last number has no place there, and is reserved.

use lara_graph::low_level::{LowLevel, LowLevelMut};
use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeLabel};

use crate::change::Change;
use crate::id::GlobalVertexId;
use crate::partitions::removal::Lost;
use crate::partitions::tract::names::Here;
use crate::partitions::{Applied, Error, GHOST, Labeled, Removed};
use crate::value::{AnyProperty, PropertyType, PropertyValue};

/// A change to what a vertex has of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::partitions) enum Own {
    /// Gives it a value under a property.
    Set(AnyProperty, PropertyValue),
    /// Takes away what it has under a property, read as a type.
    Unset(AnyProperty, PropertyType),
    /// Gives it a label.
    Label(NodeLabel),
    /// Takes a label away.
    Unlabel(NodeLabel),
}

impl Own {
    /// The change that `change` is to what a vertex has of its own, and the
    /// vertex, if it is one.
    pub(in crate::partitions) const fn of(change: &Change) -> Option<(GlobalVertexId, Self)> {
        Some(match *change {
            Change::SetProperty {
                vertex,
                property,
                value,
            } => (vertex, Self::Set(property, value)),
            Change::RemoveProperty {
                vertex,
                property,
                of,
            } => (vertex, Self::Unset(property, of)),
            Change::AddNodeLabel { vertex, label } => (vertex, Self::Label(label)),
            Change::RemoveNodeLabel { vertex, label } => (vertex, Self::Unlabel(label)),
            Change::AddNode { .. }
            | Change::PlaceNode { .. }
            | Change::RemoveNode(_)
            | Change::AddEdge(_)
            | Change::AddEdgeWithValue { .. }
            | Change::RemoveEdge(_)
            | Change::RemoveEdgeWithValue { .. } => return None,
        })
    }

    /// Makes it to the vertex `at` of `graph`.
    pub(super) fn make<M: Memory>(self, graph: &mut Graph<M>, at: Here) -> Result<Applied, Error> {
        match self {
            Self::Set(property, value) => set_property(graph, at, property, value),
            Self::Unset(property, of) => remove_property(graph, at, property, of),
            Self::Label(label) => add_node_label(graph, at, label),
            Self::Unlabel(label) => remove_node_label(graph, at, label),
        }
    }

    /// What takes it back, once it did what `applied` says, unless there is
    /// nothing to take back.
    pub(super) const fn back(self, applied: Applied) -> Option<Self> {
        match (self, applied) {
            (Self::Set(property, value), Applied::Valued(None)) => {
                Some(Self::Unset(property, value.value_type()))
            }
            (Self::Set(property, _) | Self::Unset(property, _), Applied::Valued(Some(was))) => {
                Some(Self::Set(property, was))
            }
            (Self::Label(label), Applied::Labeled(Labeled::New)) => Some(Self::Unlabel(label)),
            (Self::Unlabel(label), Applied::Unlabeled(Removed::Gone)) => Some(Self::Label(label)),
            _ => None,
        }
    }
}

/// Gives the vertex `at` of `graph` `value` under `property`. When it fails for want of
/// room, the property may be left with the value's type.
fn set_property<M: Memory>(
    graph: &mut Graph<M>,
    at: Here,
    property: AnyProperty,
    value: PropertyValue,
) -> Result<Applied, Error> {
    let was = property_of(graph, at, property)?;
    let (kept, of) = (kept_as(property)?, value.value_type());
    let mut graph = LowLevelMut::new(graph);
    graph
        .declare_column_kind(kept, of.width(), of.kind())
        .and_then(|()| graph.set_node_value(at.node(), kept, value.bytes()))
        .map_err(|source| at.failed(source))?;
    Ok(Applied::Valued(was))
}

/// Takes away what the vertex `at` of `graph` has under `property`, whose values are
/// read as `of`.
fn remove_property<M: Memory>(
    graph: &mut Graph<M>,
    at: Here,
    property: AnyProperty,
    of: PropertyType,
) -> Result<Applied, Error> {
    let was = property_of(graph, at, property)?;
    if let Some(was) = was {
        if !was.value_type().reads_as(of) {
            return Err(at.failed(lara_graph::Error::WrongKind));
        }
        let _had: bool = LowLevelMut::new(graph)
            .clear_node_value(at.node(), kept_as(property)?)
            .map_err(|source| at.failed(source))?;
    }
    Ok(Applied::Valued(was))
}

/// Gives the vertex `at` of `graph` `label`.
fn add_node_label<M: Memory>(
    graph: &mut Graph<M>,
    at: Here,
    label: NodeLabel,
) -> Result<Applied, Error> {
    let new = graph
        .add_node_label(at.node(), unreserved(label)?)
        .map_err(|source| at.failed(source))?;
    Ok(Applied::Labeled(if new {
        Labeled::New
    } else {
        Labeled::Already
    }))
}

/// Takes `label` away from the vertex `at` of `graph`.
fn remove_node_label<M: Memory>(
    graph: &mut Graph<M>,
    at: Here,
    label: NodeLabel,
) -> Result<Applied, Error> {
    let had = graph
        .remove_node_label(at.node(), unreserved(label)?)
        .map_err(|source| at.failed(source))?;
    Ok(Applied::Unlabeled(if had {
        Removed::Gone
    } else {
        Removed::Absent
    }))
}

/// The labels of the vertex `at` of `graph`, ascending.
pub(in crate::partitions) fn node_labels<M: Memory>(
    graph: &Graph<M>,
    at: Here,
) -> Result<Vec<NodeLabel>, Error> {
    graph
        .node_labels(at.node())
        .map_err(|source| at.failed(source))
}

/// `label`, unless it is the one ghosts carry.
pub(super) fn unreserved(label: NodeLabel) -> Result<NodeLabel, Error> {
    if label == GHOST {
        Err(Error::ReservedLabel)
    } else {
        Ok(label)
    }
}

/// Checks that `property`, if there is one, is not the one kept for the
/// database: whether the vertex is there does not matter then.
pub(in crate::partitions) fn check_reserved(property: Option<AnyProperty>) -> Result<(), Error> {
    property.map_or(Ok(()), |property| kept_as(property).map(drop))
}

/// What the graph keeps `property` of vertices as.
pub(in crate::partitions) fn kept_as(property: AnyProperty) -> Result<AnyProperty, Error> {
    let past = property.id().checked_add(1);
    past.map(AnyProperty::new).ok_or(Error::ReservedProperty)
}

/// What the vertex `at` of `graph` has under `property`: what
/// [`Partitions::property`] reads, from the graph alone.
pub(in crate::partitions) fn property_of<M: Memory>(
    graph: &Graph<M>,
    at: Here,
    property: AnyProperty,
) -> Result<Option<PropertyValue>, Error> {
    let kept = kept_as(property)?;
    let of = type_of(LowLevel::new(graph), kept);
    of.map_or(Ok(None), |of| value_of(graph, at, kept, of))
}

/// The properties that a graph keeps something under, or ever did, and the
/// types of what it keeps, by the numbers of the properties, ascending.
pub(in crate::partitions) struct Columns(Vec<(AnyProperty, PropertyType)>);

impl Columns {
    /// Those of `graph`.
    pub(in crate::partitions) fn of<M: Memory>(graph: &Graph<M>) -> Self {
        let graph = LowLevel::new(graph);
        // The one of names comes before the first.
        let numbers = graph.columns().filter_map(|kept| kept.checked_sub(1));
        let columns = numbers.filter_map(|number| {
            let property = AnyProperty::new(number);
            Some((property, type_of(graph, kept_as(property).ok()?)?))
        });
        Self(columns.collect())
    }

    /// What the vertex `at` of `graph`, which these are of, has under each that it has
    /// something under.
    pub(in crate::partitions) fn values<M: Memory>(
        &self,
        graph: &Graph<M>,
        at: Here,
    ) -> Result<Vec<(AnyProperty, PropertyValue)>, Error> {
        let values = self.0.iter().filter_map(|(property, of)| {
            let value = kept_as(*property).and_then(|kept| value_of(graph, at, kept, *of));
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

/// What the vertex `at` of `graph` has as `kept`, whose values are `of` a type.
fn value_of<M: Memory>(
    graph: &Graph<M>,
    at: Here,
    kept: AnyProperty,
    of: PropertyType,
) -> Result<Option<PropertyValue>, Error> {
    let mut value = PropertyValue::zero(of);
    let has = LowLevel::new(graph)
        .node_value(at.node(), kept, value.bytes_mut())
        .map_err(|source| at.failed(source))?;
    Ok(has.then_some(value))
}

/// All that the vertex `at` of `graph` has of its own, and the vertex itself last.
pub(in crate::partitions) fn all<M: Memory>(
    graph: &Graph<M>,
    at: Here,
) -> Result<Vec<Lost>, Error> {
    let labels = node_labels(graph, at)?;
    let values = Columns::of(graph).values(graph, at)?.into_iter();
    let values = values.map(|(property, value)| Lost::Value(property, value));
    let all = labels.into_iter().map(Lost::Label).chain(values);
    Ok(all.chain([Lost::Vertex]).collect())
}

#[cfg(test)]
mod tests {
    use super::{Own, PropertyValue};
    use crate::partitions::{Applied, Labeled, Removed};
    use lara_graph::{NodeLabel, Property};

    #[test]
    fn what_takes_a_change_back_is_told_by_what_it_did() {
        let property = Property::new(3);
        let [old, new] = [1_u64, 2].map(|value| PropertyValue::of(&value).unwrap());
        let label = NodeLabel::new(4);
        let of = new.value_type();
        let set = |value| Some(Own::Set(property, value));
        for (change, applied, back) in [
            (
                Own::Set(property, new),
                Applied::Valued(None),
                Some(Own::Unset(property, of)),
            ),
            (
                Own::Set(property, new),
                Applied::Valued(Some(old)),
                set(old),
            ),
            (
                Own::Unset(property, of),
                Applied::Valued(Some(old)),
                set(old),
            ),
            (Own::Unset(property, of), Applied::Valued(None), None),
            (
                Own::Label(label),
                Applied::Labeled(Labeled::New),
                Some(Own::Unlabel(label)),
            ),
            (Own::Label(label), Applied::Labeled(Labeled::Already), None),
            (
                Own::Unlabel(label),
                Applied::Unlabeled(Removed::Gone),
                Some(Own::Label(label)),
            ),
            (
                Own::Unlabel(label),
                Applied::Unlabeled(Removed::Absent),
                None,
            ),
        ] {
            assert_eq!(change.back(applied), back, "{change:?} {applied:?}");
        }
    }
}
