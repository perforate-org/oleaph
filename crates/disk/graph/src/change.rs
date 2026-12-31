//! The changes a replica applies to the partitions it holds, and how they
//! are written in a log.

pub(crate) mod deed;
pub(crate) mod intents;
pub(crate) mod own;
pub(crate) mod place;
pub(crate) mod row;
pub(crate) mod seen;
pub(crate) mod spot;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

use crate::change::place::Place;
use crate::id::{Ends, GlobalVertexId, Vgp, is_named};
use crate::intent::EdgeIntent;
use crate::refusal::Refusal;
use crate::value::{AnyProperty, EdgeValue, PropertyType, PropertyValue};

const ADD_NODE: u8 = 1;
const ADD_EDGE: u8 = 2;
const REMOVE_EDGE: u8 = 3;
const PLACE_NODE: u8 = 4;
const SET_PROPERTY: u8 = 5;
const REMOVE_PROPERTY: u8 = 6;
const ADD_NODE_LABEL: u8 = 7;
const REMOVE_NODE_LABEL: u8 = 8;
const ADD_EDGE_WITH_VALUE: u8 = 9;
const REMOVE_NODE: u8 = 10;
const REMOVE_EDGE_WITH_VALUE: u8 = 11;

/// A change to a shard's graph.
///
/// Replicas that apply the same changes in
/// the same order to the same partitions hold the same graph: a change
/// reads nothing but the partitions, and a graph numbers its nodes in the
/// order they are added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// A vertex in `vgp` with `labels`, numbered next in its graph.
    AddNode {
        /// The partition the vertex lives in.
        vgp: Vgp,
        /// Its labels, in any order, repeats counted once.
        labels: Vec<NodeLabel>,
    },
    /// A vertex with `labels`, as [`Change::AddNode`], in the partition of
    /// `place` that is worth the most as it is added.
    PlaceNode {
        /// The partitions it may live in.
        place: Place,
        /// Its labels, in any order, repeats counted once.
        labels: Vec<NodeLabel>,
    },
    /// An edge, alongside any it already has with the same ends and label.
    AddEdge(Ends),
    /// An edge as [`Change::AddEdge`] adds one, carrying a value. The first
    /// edge of a label in a partition gives the values of all of them there
    /// their type, or none.
    AddEdgeWithValue {
        /// The edge.
        ends: Ends,
        /// What it carries.
        value: EdgeValue,
    },
    /// One edge fewer with these ends and label, if there is one: of
    /// several, one that carries the least value.
    RemoveEdge(Ends),
    /// One edge fewer with these ends and label that carries a value, if
    /// there is one.
    RemoveEdgeWithValue {
        /// The edge.
        ends: Ends,
        /// What it carries.
        value: EdgeValue,
    },
    /// A vertex's value of a property, in place of any it had. The first
    /// value kept under a property in a partition gives it its type there.
    SetProperty {
        /// The vertex.
        vertex: GlobalVertexId,
        /// The property.
        property: AnyProperty,
        /// What it has from then on.
        value: PropertyValue,
    },
    /// No value of a property for a vertex from then on.
    RemoveProperty {
        /// The vertex.
        vertex: GlobalVertexId,
        /// The property.
        property: AnyProperty,
        /// The type its value is read as.
        of: PropertyType,
    },
    /// A label for a vertex.
    AddNodeLabel {
        /// The vertex.
        vertex: GlobalVertexId,
        /// The label.
        label: NodeLabel,
    },
    /// One label fewer for a vertex, if it has it.
    RemoveNodeLabel {
        /// The vertex.
        vertex: GlobalVertexId,
        /// The label.
        label: NodeLabel,
    },
    /// A vertex fewer, and with it its labels, its properties and every
    /// edge at it, when each partition those lead to is held here and they
    /// are not too many for one command.
    RemoveNode(GlobalVertexId),
}

impl Change {
    /// The partitions it changes, or may choose among to change one, each
    /// once, ascending: of a vertex it removes, the vertex's own alone, as
    /// only the graph knows where its edges lead.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
        let place = match self {
            Self::AddNode { vgp, .. } => Some(Place::from(*vgp)),
            Self::PlaceNode { place, .. } => Some(place.clone()),
            Self::SetProperty { vertex, .. }
            | Self::RemoveProperty { vertex, .. }
            | Self::AddNodeLabel { vertex, .. }
            | Self::RemoveNodeLabel { vertex, .. }
            | Self::RemoveNode(vertex) => Some(Place::from(vertex.vgp())),
            Self::AddEdge(_)
            | Self::AddEdgeWithValue { .. }
            | Self::RemoveEdge(_)
            | Self::RemoveEdgeWithValue { .. } => None,
        };
        let ends = self.intent().into_iter().flat_map(|edge| edge.vgps());
        let places = place.into_iter().flat_map(|place| place.vgps());
        places.chain(ends)
    }

    /// The property it gives a vertex or takes away, if it does.
    pub(crate) const fn property(&self) -> Option<AnyProperty> {
        match self {
            Self::SetProperty { property, .. } | Self::RemoveProperty { property, .. } => {
                Some(*property)
            }
            Self::AddNode { .. }
            | Self::PlaceNode { .. }
            | Self::AddNodeLabel { .. }
            | Self::RemoveNodeLabel { .. }
            | Self::RemoveNode(_)
            | Self::AddEdge(_)
            | Self::AddEdgeWithValue { .. }
            | Self::RemoveEdge(_)
            | Self::RemoveEdgeWithValue { .. } => None,
        }
    }

    /// The labels of the vertex it adds, if it adds one.
    #[must_use]
    pub(crate) fn newcomer(&self) -> Option<&[NodeLabel]> {
        match self {
            Self::AddNode { labels, .. } | Self::PlaceNode { labels, .. } => Some(labels),
            Self::SetProperty { .. }
            | Self::RemoveProperty { .. }
            | Self::AddNodeLabel { .. }
            | Self::RemoveNodeLabel { .. }
            | Self::RemoveNode(_)
            | Self::AddEdge(_)
            | Self::AddEdgeWithValue { .. }
            | Self::RemoveEdge(_)
            | Self::RemoveEdgeWithValue { .. } => None,
        }
    }

    /// What it means to do to an edge, on a shard that holds both ends;
    /// `None` when it is a vertex it adds, changes or removes.
    #[must_use]
    pub const fn intent(&self) -> Option<EdgeIntent> {
        match self {
            Self::AddNode { .. }
            | Self::PlaceNode { .. }
            | Self::SetProperty { .. }
            | Self::RemoveProperty { .. }
            | Self::AddNodeLabel { .. }
            | Self::RemoveNodeLabel { .. }
            | Self::RemoveNode(_) => None,
            Self::AddEdge(ends) => Some(EdgeIntent::link(*ends)),
            Self::AddEdgeWithValue { ends, value } => {
                Some(EdgeIntent::link_with_value(*ends, *value))
            }
            Self::RemoveEdge(ends) => Some(EdgeIntent::unlink(*ends)),
            Self::RemoveEdgeWithValue { ends, value } => {
                Some(EdgeIntent::unlink_with_value(*ends, *value))
            }
        }
    }

    /// The change, as a program may make it that numbers its labels and
    /// properties itself.
    ///
    /// A vertex that it removes may have others all the same, which only the
    /// graph can tell.
    ///
    /// # Errors
    ///
    /// [`Refusal::ReservedLabel`] and [`Refusal::ReservedProperty`] when it
    /// gives or takes away a label or a property that goes by a name.
    pub fn by_number(self) -> Result<Self, Refusal> {
        let nodes = |labels: &[NodeLabel]| labels.iter().any(|label| is_named(label.id()));
        let edges = |label: EdgeLabel| is_named(label.id());
        let property = |property: AnyProperty| is_named(property.id());
        let refusal = match &self {
            Self::AddNode { labels, .. } | Self::PlaceNode { labels, .. } if nodes(labels) => {
                Refusal::ReservedLabel
            }
            Self::AddNodeLabel { label, .. } | Self::RemoveNodeLabel { label, .. }
                if nodes(&[*label]) =>
            {
                Refusal::ReservedLabel
            }
            Self::AddEdge(ends)
            | Self::AddEdgeWithValue { ends, .. }
            | Self::RemoveEdge(ends)
            | Self::RemoveEdgeWithValue { ends, .. }
                if edges(ends.label()) =>
            {
                Refusal::ReservedLabel
            }
            Self::SetProperty { property: of, .. } | Self::RemoveProperty { property: of, .. }
                if property(*of) =>
            {
                Refusal::ReservedProperty
            }
            Self::AddNode { .. }
            | Self::PlaceNode { .. }
            | Self::AddNodeLabel { .. }
            | Self::RemoveNodeLabel { .. }
            | Self::AddEdge(_)
            | Self::AddEdgeWithValue { .. }
            | Self::RemoveEdge(_)
            | Self::RemoveEdgeWithValue { .. }
            | Self::SetProperty { .. }
            | Self::RemoveProperty { .. }
            | Self::RemoveNode(_) => return Ok(self),
        };
        Err(refusal)
    }

    /// Appends the change to `out`.
    ///
    /// ```text
    /// AddNode:    1 | vgp u32 | count u32 | label u16 * count
    /// AddEdge:    2 | from u64 | label u16 | to u64
    /// RemoveEdge: 3 | from u64 | label u16 | to u64
    /// PlaceNode:  4 | otherwise u32 | near u32 | (vgp u32 | neighbors u32) * near
    ///               | count u32 | label u16 * count
    /// SetProperty:     5 | vertex u64 | property u16 | value
    /// RemoveProperty:  6 | vertex u64 | property u16 | type
    /// AddNodeLabel:    7 | vertex u64 | label u16
    /// RemoveNodeLabel: 8 | vertex u64 | label u16
    /// AddEdgeWithValue: 9 | from u64 | label u16 | to u64 | value
    /// RemoveNode:     10 | vertex u64
    /// RemoveEdgeWithValue: 11 | from u64 | label u16 | to u64 | value
    /// ```
    ///
    /// `value` and `type` are as [`PropertyValue`]'s module writes them.
    ///
    /// # Errors
    ///
    /// [`TooManyLabels`] when a vertex is given more labels than a `u32`
    /// counts; nothing is appended then.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooManyLabels> {
        match self {
            Self::AddNode { vgp, labels } => {
                let count = count(labels)?;
                out.push(ADD_NODE);
                vgp.encode(out);
                put_labels(out, count, labels);
            }
            Self::PlaceNode { place, labels } => {
                let count = count(labels)?;
                out.push(PLACE_NODE);
                place.encode(out);
                put_labels(out, count, labels);
            }
            Self::AddEdge(ends) => {
                out.push(ADD_EDGE);
                ends.encode(out);
            }
            Self::AddEdgeWithValue { ends, value } => {
                out.push(ADD_EDGE_WITH_VALUE);
                ends.encode(out);
                value.encode(out);
            }
            Self::RemoveEdge(ends) => {
                out.push(REMOVE_EDGE);
                ends.encode(out);
            }
            Self::RemoveEdgeWithValue { ends, value } => {
                out.push(REMOVE_EDGE_WITH_VALUE);
                ends.encode(out);
                value.encode(out);
            }
            Self::SetProperty {
                vertex,
                property,
                value,
            } => {
                put_at(out, SET_PROPERTY, *vertex, property.id());
                value.encode(out);
            }
            Self::RemoveProperty {
                vertex,
                property,
                of,
            } => {
                put_at(out, REMOVE_PROPERTY, *vertex, property.id());
                of.encode(out);
            }
            Self::AddNodeLabel { vertex, label } => {
                put_at(out, ADD_NODE_LABEL, *vertex, label.id());
            }
            Self::RemoveNodeLabel { vertex, label } => {
                put_at(out, REMOVE_NODE_LABEL, *vertex, label.id());
            }
            Self::RemoveNode(vertex) => {
                out.push(REMOVE_NODE);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
        }
        Ok(())
    }

    /// Takes one change off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a change this build does not know,
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set or a
    /// value no graph keeps, and [`DecodeError::Truncated`] when the
    /// input ends inside the change.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ADD_NODE => {
                let vgp = Vgp::decode(reader)?;
                let labels = labels(reader)?;
                Ok(Self::AddNode { vgp, labels })
            }
            PLACE_NODE => {
                let place = Place::decode(reader)?;
                let labels = labels(reader)?;
                Ok(Self::PlaceNode { place, labels })
            }
            ADD_EDGE => Ok(Self::AddEdge(Ends::decode(reader)?)),
            REMOVE_EDGE => Ok(Self::RemoveEdge(Ends::decode(reader)?)),
            ADD_EDGE_WITH_VALUE => Ok(Self::AddEdgeWithValue {
                ends: Ends::decode(reader)?,
                value: EdgeValue::decode(reader)?,
            }),
            REMOVE_EDGE_WITH_VALUE => Ok(Self::RemoveEdgeWithValue {
                ends: Ends::decode(reader)?,
                value: EdgeValue::decode(reader)?,
            }),
            SET_PROPERTY => Ok(Self::SetProperty {
                vertex: GlobalVertexId::decode(reader)?,
                property: AnyProperty::new(reader.read::<u16>()?),
                value: PropertyValue::decode(reader)?,
            }),
            REMOVE_PROPERTY => Ok(Self::RemoveProperty {
                vertex: GlobalVertexId::decode(reader)?,
                property: AnyProperty::new(reader.read::<u16>()?),
                of: PropertyType::decode(reader)?,
            }),
            ADD_NODE_LABEL => Ok(Self::AddNodeLabel {
                vertex: GlobalVertexId::decode(reader)?,
                label: NodeLabel::new(reader.read::<u16>()?),
            }),
            REMOVE_NODE_LABEL => Ok(Self::RemoveNodeLabel {
                vertex: GlobalVertexId::decode(reader)?,
                label: NodeLabel::new(reader.read::<u16>()?),
            }),
            REMOVE_NODE => Ok(Self::RemoveNode(GlobalVertexId::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Appends the tag of a change to what `vertex` has of its own, the
/// vertex, and the number of the label or property.
fn put_at(out: &mut Vec<u8>, tag: u8, vertex: GlobalVertexId, id: u16) {
    out.push(tag);
    out.extend_from_slice(&vertex.to_bits().to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
}

/// How many `labels` there are.
fn count(labels: &[NodeLabel]) -> Result<u32, TooManyLabels> {
    u32::try_from(labels.len()).map_err(|_| TooManyLabels)
}

/// Appends `count`, how many `labels` there are, and each.
fn put_labels(out: &mut Vec<u8>, count: u32, labels: &[NodeLabel]) {
    out.extend_from_slice(&count.to_le_bytes());
    for label in labels {
        out.extend_from_slice(&label.id().to_le_bytes());
    }
}

/// Takes labels, as [`put_labels`] wrote them, off the front of `reader`.
fn labels(reader: &mut Reader<'_>) -> Result<Vec<NodeLabel>, DecodeError> {
    let count = reader.read::<u32>()?;
    // Each label takes two bytes, so a count the input cannot hold fails
    // before anything is reserved for it.
    let mut labels = Vec::with_capacity(
        reader
            .remaining()
            .min(usize::try_from(count).unwrap_or(usize::MAX)),
    );
    for _ in 0..count {
        labels.push(NodeLabel::new(reader.read::<u16>()?));
    }
    Ok(labels)
}

/// A vertex given more labels than a `u32` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a vertex is given more labels than a u32 counts")]
#[non_exhaustive]
pub struct TooManyLabels;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::FIRST_NAMED;
    use crate::value::tests::{carried, values};
    use lara_graph::NodeId;
    use proptest::prelude::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (0..Vgp::COUNT, any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn ends() -> impl Strategy<Value = Ends> {
        (vertices(), any::<u16>(), vertices())
            .prop_map(|(from, label, to)| Ends::new(from, EdgeLabel::new(label), to))
    }

    fn changes() -> impl Strategy<Value = Change> {
        prop_oneof![
            (0..Vgp::COUNT, proptest::collection::vec(any::<u16>(), 0..8)).prop_map(
                |(vgp, labels)| Change::AddNode {
                    vgp: Vgp::new(vgp),
                    labels: labels.into_iter().map(NodeLabel::new).collect(),
                }
            ),
            (
                proptest::collection::vec(0_u32..4, 0..8),
                0..Vgp::COUNT,
                proptest::collection::vec(any::<u16>(), 0..8)
            )
                .prop_map(|(near, otherwise, labels)| Change::PlaceNode {
                    place: Place::near(near.into_iter().map(Vgp::new), Vgp::new(otherwise)),
                    labels: labels.into_iter().map(NodeLabel::new).collect(),
                }),
            ends().prop_map(Change::AddEdge),
            ends().prop_map(Change::RemoveEdge),
            vertices().prop_map(Change::RemoveNode),
            (ends(), carried()).prop_map(|(ends, value)| Change::AddEdgeWithValue { ends, value }),
            (ends(), carried())
                .prop_map(|(ends, value)| Change::RemoveEdgeWithValue { ends, value }),
            (vertices(), any::<u16>(), values()).prop_map(|(vertex, id, value)| {
                Change::SetProperty {
                    vertex,
                    property: AnyProperty::new(id),
                    value,
                }
            }),
            (vertices(), any::<u16>(), values()).prop_map(|(vertex, id, value)| {
                Change::RemoveProperty {
                    vertex,
                    property: AnyProperty::new(id),
                    of: value.value_type(),
                }
            }),
            (vertices(), any::<u16>()).prop_map(|(vertex, id)| Change::AddNodeLabel {
                vertex,
                label: NodeLabel::new(id),
            }),
            (vertices(), any::<u16>()).prop_map(|(vertex, id)| Change::RemoveNodeLabel {
                vertex,
                label: NodeLabel::new(id),
            }),
        ]
    }

    proptest! {
        #[test]
        fn round_trips(change in changes()) {
            let mut out = Vec::new();
            change.encode(&mut out)?;
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Change::decode(&mut reader)?, change);
            reader.finish()?;
        }

        #[test]
        fn decoding_any_bytes_fails_or_stops_within_them(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let mut reader = Reader::new(&bytes);
            if let Ok(change) = Change::decode(&mut reader) {
                let used = bytes.len().saturating_sub(reader.remaining());
                let mut again = Vec::new();
                change.encode(&mut again)?;
                prop_assert_eq!(Some(&again[..]), bytes.get(..used), "what decodes encodes back to the same bytes");
            }
        }
    }

    /// Every change that goes by `number`, and how it is refused.
    fn by(number: u16) -> Vec<(Change, Refusal)> {
        let vertex = GlobalVertexId::from_bits(7).unwrap();
        let ends = Ends::new(vertex, EdgeLabel::new(number), vertex);
        let (label, property) = (NodeLabel::new(number), AnyProperty::new(number));
        let labels = vec![NodeLabel::new(0), label];
        let value = EdgeValue::of(&1_u32).unwrap();
        let had = PropertyValue::of(&1_u32).unwrap();
        let labeled = [
            Change::AddNode {
                vgp: Vgp::new(1),
                labels: labels.clone(),
            },
            Change::PlaceNode {
                place: Vgp::new(1).into(),
                labels,
            },
            Change::AddNodeLabel { vertex, label },
            Change::RemoveNodeLabel { vertex, label },
            Change::AddEdge(ends),
            Change::AddEdgeWithValue { ends, value },
            Change::RemoveEdge(ends),
            Change::RemoveEdgeWithValue { ends, value },
        ];
        let kept = [
            Change::SetProperty {
                vertex,
                property,
                value: had,
            },
            Change::RemoveProperty {
                vertex,
                property,
                of: had.value_type(),
            },
        ];
        let labeled = labeled.map(|change| (change, Refusal::ReservedLabel));
        let kept = kept.map(|change| (change, Refusal::ReservedProperty));
        labeled.into_iter().chain(kept).collect()
    }

    #[test]
    fn a_program_changes_what_goes_by_its_own_numbers() {
        for (change, _) in by(FIRST_NAMED - 1) {
            assert_eq!(change.clone().by_number(), Ok(change));
        }
        let removal = Change::RemoveNode(GlobalVertexId::from_bits(7).unwrap());
        assert_eq!(removal.clone().by_number(), Ok(removal));
        assert!(!is_named(FIRST_NAMED - 1));
    }

    #[test]
    fn a_program_changes_nothing_that_goes_by_a_name() {
        for number in [FIRST_NAMED, u16::MAX] {
            assert!(is_named(number));
            for (change, refusal) in by(number) {
                assert_eq!(change.by_number(), Err(refusal));
            }
        }
    }
}
