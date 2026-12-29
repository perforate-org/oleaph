//! What a change did to a graph, and how it is written.
//!
//! Things of one [`Sort`] are many, and it says all but this of each, relative
//! to the vertex it was done at:
//!
//! ```text
//! an edge came, or went   = other end, value
//! a value changed         = value, the one before
//! other end               = its bits less the vertex's, zigzag, LEB128
//! value                   = as the graph writes it, left out where there is none
//! ```

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};

use super::natural;
use crate::id::{GlobalVertexId, Step};
use crate::partitions::removal::Side;
use crate::value::{EdgeValue, PropertyValue};

/// Whether a thing done says a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Valued {
    Yes,
    No,
}

impl Valued {
    const fn of<T>(value: Option<&T>) -> Self {
        if value.is_some() { Self::Yes } else { Self::No }
    }

    /// The value that `read` reads, if there is one.
    fn then<T>(
        self,
        read: impl FnOnce() -> Result<T, DecodeError>,
    ) -> Result<Option<T>, DecodeError> {
        match self {
            Self::Yes => read().map(Some),
            Self::No => Ok(None),
        }
    }
}

/// What things done alike have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Vertex,
    Added(Step, Valued),
    Removed(Step, Valued),
    Valued(u16, Valued),
    Labeled(NodeLabel),
    Unlabeled(NodeLabel),
    Gone,
}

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

    /// What it has in common with others.
    pub(super) const fn sort(&self) -> Sort {
        match self {
            Self::Vertex => Sort::Vertex,
            Self::Added(side) => Sort::Added(side.step(), Valued::of(side.value().as_ref())),
            Self::Removed(side) => Sort::Removed(side.step(), Valued::of(side.value().as_ref())),
            Self::Valued { property, was } => Sort::Valued(*property, Valued::of(was.as_ref())),
            Self::Labeled(label) => Sort::Labeled(*label),
            Self::Unlabeled(label) => Sort::Unlabeled(*label),
            Self::Gone => Sort::Gone,
        }
    }

    /// Appends what its sort does not say of it, done at `vertex`, as the
    /// module docs write it.
    pub(super) fn encode(&self, vertex: GlobalVertexId, out: &mut Vec<u8>) {
        match self {
            Self::Added(side) | Self::Removed(side) => {
                natural::put(out, zigzag(vertex.to_bits(), side.other().to_bits()));
                if let Some(value) = side.value() {
                    value.encode(out);
                }
            }
            Self::Valued { was: Some(was), .. } => was.encode(out),
            Self::Valued { was: None, .. }
            | Self::Vertex
            | Self::Labeled(_)
            | Self::Unlabeled(_)
            | Self::Gone => {}
        }
    }

    /// Takes a thing of `sort`, done at `vertex`, off the front of `reader`.
    pub(super) fn decode(
        sort: Sort,
        vertex: GlobalVertexId,
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        let mut side = |step: Step, valued: Valued| {
            let other = zagzig(vertex.to_bits(), natural::take(reader)?);
            let other = GlobalVertexId::from_bits(other).ok_or(DecodeError::Invalid)?;
            let value = valued.then(|| EdgeValue::decode(reader))?;
            Ok(Side::new(step.label(), step.direction(), other).carrying(value))
        };
        Ok(match sort {
            Sort::Vertex => Self::Vertex,
            Sort::Added(step, valued) => Self::Added(side(step, valued)?),
            Sort::Removed(step, valued) => Self::Removed(side(step, valued)?),
            Sort::Valued(property, valued) => Self::Valued {
                property,
                was: valued.then(|| PropertyValue::decode(reader))?,
            },
            Sort::Labeled(label) => Self::Labeled(label),
            Sort::Unlabeled(label) => Self::Unlabeled(label),
            Sort::Gone => Self::Gone,
        })
    }
}

/// How far `to` is from `from`, on either side, small when they are close: the
/// distance twice, and one less on the side below.
const fn zigzag(from: u64, to: u64) -> u64 {
    match to.checked_sub(from) {
        Some(past) => past.wrapping_shl(1),
        None => from.wrapping_sub(to).wrapping_shl(1).wrapping_sub(1),
    }
}

/// What lies as far from `from` as [`zigzag`] said.
const fn zagzig(from: u64, far: u64) -> u64 {
    let half = far.div_ceil(2);
    if far.is_multiple_of(2) {
        from.wrapping_add(half)
    } else {
        from.wrapping_sub(half)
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
        fn what_was_done_comes_back_as_it_was(vertex in vertex(), done in done()) {
            let mut bytes = Vec::new();
            done.encode(vertex, &mut bytes);
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Done::decode(done.sort(), vertex, &mut reader), Ok(done));
            prop_assert_eq!(reader.finish(), Ok(()));
        }
    }

    #[test]
    fn what_is_close_takes_few_bytes() {
        let far = |from, to| {
            let far = zigzag(from, to);
            assert_eq!(zagzig(from, far), to, "{from} to {to}");
            far
        };
        assert_eq!([far(7, 7), far(7, 6), far(7, 8), far(7, 5)], [0, 1, 2, 3]);
        // The ends of the ids there are.
        assert_eq!(far(0, 1 << 53), 1 << 54);
        assert_eq!(far(1 << 53, 0), (1 << 54) - 1);
    }
}
