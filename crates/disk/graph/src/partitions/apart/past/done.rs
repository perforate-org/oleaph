//! What a change did to a graph, and how it is written.
//!
//! ```text
//! done = 1                             a vertex came
//!      | 2 edge | 3 edge               an edge came, or went
//!      | 4 property u16 (value)?       a value changed: the one before
//!      | 5 label u16 | 6 label u16     a label came, or went
//!      | 7                             the vertex went
//! edge = as Side::encode writes it
//! ```

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};

use crate::partitions::removal::Side;
use crate::value::PropertyValue;

const VERTEX: u8 = 1;
const ADDED: u8 = 2;
const REMOVED: u8 = 3;
const VALUED: u8 = 4;
const LABELED: u8 = 5;
const UNLABELED: u8 = 6;
const GONE: u8 = 7;

/// What a change did at a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::partitions) enum Done {
    /// It added the vertex.
    Vertex,
    /// It added an edge of the vertex.
    Added(Side),
    /// It removed one.
    Removed(Side),
    /// It gave or took away the vertex's value of a property.
    Valued {
        property: u16,
        /// What the vertex had before.
        was: Option<PropertyValue>,
    },
    /// It gave the vertex a label it did not have.
    Labeled(NodeLabel),
    /// It took away one it had.
    Unlabeled(NodeLabel),
    /// It removed the vertex, after all it had.
    Gone,
}

impl Done {
    /// The edge it added, if it did.
    pub(super) const fn added(&self) -> Option<&Side> {
        if let Self::Added(side) = self {
            Some(side)
        } else {
            None
        }
    }

    /// The edge it removed, if it did.
    pub(super) const fn removed(&self) -> Option<&Side> {
        if let Self::Removed(side) = self {
            Some(side)
        } else {
            None
        }
    }

    /// The property whose value it changed, if that is what it did, and what
    /// the vertex had under it before.
    pub(super) const fn valued(&self) -> Option<(u16, Option<PropertyValue>)> {
        if let Self::Valued { property, was } = self {
            Some((*property, *was))
        } else {
            None
        }
    }

    /// Appends it as the module docs write it.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Vertex => out.push(VERTEX),
            Self::Added(side) => {
                out.push(ADDED);
                side.encode(out);
            }
            Self::Removed(side) => {
                out.push(REMOVED);
                side.encode(out);
            }
            Self::Valued { property, was } => {
                out.push(VALUED);
                out.extend_from_slice(&property.to_le_bytes());
                if let Some(was) = was {
                    was.encode(out);
                }
            }
            Self::Labeled(label) => {
                out.push(LABELED);
                out.extend_from_slice(&label.id().to_le_bytes());
            }
            Self::Unlabeled(label) => {
                out.push(UNLABELED);
                out.extend_from_slice(&label.id().to_le_bytes());
            }
            Self::Gone => out.push(GONE),
        }
    }

    /// Reads all that is left of `reader` as [`Self::encode`] wrote it.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            VERTEX => Self::Vertex,
            ADDED => Self::Added(Side::decode(reader)?),
            REMOVED => Self::Removed(Side::decode(reader)?),
            VALUED => Self::Valued {
                property: reader.read()?,
                // It is the last, and is left out where there was none.
                was: PropertyValue::decode(reader).ok(),
            },
            LABELED => Self::Labeled(NodeLabel::new(reader.read()?)),
            UNLABELED => Self::Unlabeled(NodeLabel::new(reader.read()?)),
            GONE => Self::Gone,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::*;
    use crate::id::{GlobalVertexId, Vgp};
    use crate::value::tests::{carried, values};

    fn side() -> impl Strategy<Value = Side> {
        let direction = prop_oneof![
            Just(Direction::Outgoing),
            Just(Direction::Incoming),
            Just(Direction::Undirected),
        ];
        let label = any::<u16>().prop_map(EdgeLabel::new);
        let carried = proptest::option::of(carried());
        (label, direction, vertex(), carried).prop_map(|(label, direction, other, value)| {
            Side::new(label, direction, other).carrying(value)
        })
    }

    pub(in super::super) fn vertex() -> impl Strategy<Value = GlobalVertexId> {
        (0_u32..3, 0_u32..3)
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::from(node)))
    }

    pub(in super::super) fn done() -> impl Strategy<Value = Done> {
        prop_oneof![
            Just(Done::Vertex),
            side().prop_map(Done::Added),
            side().prop_map(Done::Removed),
            (any::<u16>(), proptest::option::of(values()))
                .prop_map(|(property, was)| Done::Valued { property, was }),
            any::<u16>().prop_map(|label| Done::Labeled(NodeLabel::new(label))),
            any::<u16>().prop_map(|label| Done::Unlabeled(NodeLabel::new(label))),
            Just(Done::Gone),
        ]
    }

    proptest! {
        #[test]
        fn what_was_done_comes_back_as_it_was(done in done()) {
            let mut bytes = Vec::new();
            done.encode(&mut bytes);
            prop_assert_eq!(Done::decode(&mut Reader::new(&bytes)), Ok(done));
        }
    }
}
