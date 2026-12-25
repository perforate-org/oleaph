//! What names a vertex across a namespace, the partition it lives in and
//! its number there, an edge, its ends and its label, and a hop: the edges
//! of a label that lead one way.
//!
//! A graph knows a label or a property by its number alone. The numbers below
//! [`FIRST_NAMED`] are for the programs that number theirs themselves, as the
//! constants of a typed graph do. Those from there on go to names, and what
//! goes by a name may have a record, an entry in an index or a table beside
//! the graph: only who keeps those too changes what has one.

use std::fmt;

use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_codec::{DecodeError, Reader};

const OUTGOING: u8 = 1;
const INCOMING: u8 = 2;
const UNDIRECTED: u8 = 3;

/// The first number of a label or a property that goes by a name.
pub const FIRST_NAMED: u16 = 1 << 15;

/// Whether what goes by `number` has a name, or may be given one that no
/// program chose.
#[must_use]
pub const fn is_named(number: u16) -> bool {
    number >= FIRST_NAMED
}

/// A virtual graph partition: one lara-graph, which a shard holds whole.
///
/// A shard never splits a partition. A namespace numbers its partitions as it numbers its
/// slots, so a partition moves with the slot of the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Vgp(u16);

impl Vgp {
    /// How many partitions a namespace has.
    pub const COUNT: u16 = 16_384;

    /// Partition `number`.
    #[must_use]
    pub const fn new(number: u16) -> Self {
        Self(number)
    }

    /// The partition's number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    /// The first vertex it may hold.
    pub(crate) const fn first(self) -> GlobalVertexId {
        GlobalVertexId { vgp: self, node: 0 }
    }
}

impl fmt::Display for Vgp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "vgp {}", self.0)
    }
}

/// A vertex anywhere in a namespace: its partition and its node there.
///
/// It is the node's own number, so no table maps one
/// to the other, and it never changes while the vertex lives, wherever
/// its partition moves.
///
/// As 64 bits, most significant first:
///
/// ```text
/// 63        48 47        32 31                    0
/// | reserved  | partition  | node in its graph     |
/// ```
///
/// The reserved bits are zero; [`Self::from_bits`] refuses others, so that
/// a later format can give them meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlobalVertexId {
    vgp: Vgp,
    node: u32,
}

impl GlobalVertexId {
    /// The vertex `node` of partition `vgp`.
    #[must_use]
    pub fn new(vgp: Vgp, node: NodeId) -> Self {
        Self {
            vgp,
            node: number(node),
        }
    }

    /// The partition the vertex lives in.
    #[must_use]
    pub const fn vgp(self) -> Vgp {
        self.vgp
    }

    /// The vertex's node in its partition's graph.
    #[must_use]
    pub const fn node(self) -> NodeId {
        NodeId::new(self.node)
    }

    /// The vertex named next, in its partition or the one after; `None`
    /// past the last.
    pub(crate) fn next(self) -> Option<Self> {
        Self::from_bits(self.to_bits().checked_add(1)?)
    }

    /// The vertex as 64 bits.
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        let [vgp_high, vgp_low] = self.vgp.0.to_be_bytes();
        let [a, b, c, d] = self.node.to_be_bytes();
        u64::from_be_bytes([0, 0, vgp_high, vgp_low, a, b, c, d])
    }

    /// The vertex `bits` names; `None` when a reserved bit is set.
    #[must_use]
    pub fn from_bits(bits: u64) -> Option<Self> {
        if bits >> 48 != 0 {
            return None;
        }
        let vgp = u16::try_from(bits >> 32).ok()?;
        let node = u32::try_from(bits & u64::from(u32::MAX)).ok()?;
        Some(Self {
            vgp: Vgp(vgp),
            node,
        })
    }

    /// Takes one id, as [`Self::to_bits`] packs it, off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when a reserved bit is set, and
    /// [`DecodeError::Truncated`] when the input ends inside the id.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::from_bits(reader.read::<u64>()?).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for GlobalVertexId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vgp.0, self.node)
    }
}

/// The ends and label of a directed edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ends {
    from: GlobalVertexId,
    label: u16,
    to: GlobalVertexId,
}

impl Ends {
    /// The edge from `from` to `to` by `label`.
    #[must_use]
    pub const fn new(from: GlobalVertexId, label: EdgeLabel, to: GlobalVertexId) -> Self {
        Self {
            from,
            label: label.id(),
            to,
        }
    }

    /// The vertex the edge leaves.
    #[must_use]
    pub const fn from(self) -> GlobalVertexId {
        self.from
    }

    /// The edge's label.
    #[must_use]
    pub const fn label(self) -> EdgeLabel {
        EdgeLabel::new(self.label)
    }

    /// The vertex the edge enters.
    #[must_use]
    pub const fn to(self) -> GlobalVertexId {
        self.to
    }

    /// Appends `from u64 | label u16 | to u64`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.to_le_bytes());
        out.extend_from_slice(&self.to.to_bits().to_le_bytes());
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GlobalVertexId::decode`], and when the input ends before.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = GlobalVertexId::decode(reader)?;
        let label = reader.read::<u16>()?;
        let to = GlobalVertexId::decode(reader)?;
        Ok(Self { from, label, to })
    }
}

/// One hop: the edges it follows from each vertex it comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    label: EdgeLabel,
    direction: Direction,
}

impl Step {
    /// A hop along the edges of `label` in `direction`.
    #[must_use]
    pub const fn new(label: EdgeLabel, direction: Direction) -> Self {
        Self { label, direction }
    }

    pub(crate) const fn label(self) -> EdgeLabel {
        self.label
    }

    pub(crate) const fn direction(self) -> Direction {
        self.direction
    }

    /// Appends the hop: its label's `u16`, then its direction, 1 out, 2 in
    /// or 3 undirected.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.label.id().to_le_bytes());
        out.push(match self.direction {
            Direction::Outgoing => OUTGOING,
            Direction::Incoming => INCOMING,
            Direction::Undirected => UNDIRECTED,
        });
    }

    /// Takes one hop off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a direction this build does not know, and
    /// [`DecodeError::Truncated`] when the input ends inside the hop.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let label = EdgeLabel::new(reader.read::<u16>()?);
        let direction = match reader.read::<u8>()? {
            OUTGOING => Direction::Outgoing,
            INCOMING => Direction::Incoming,
            UNDIRECTED => Direction::Undirected,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(label, direction))
    }
}

/// A node's number. A graph numbers its nodes with `u32`s, and hands
/// them out as indices, which are at least as wide on every target this
/// builds for.
pub(crate) fn number(node: NodeId) -> u32 {
    u32::try_from(node.index()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn bits_round_trip(vgp: u16, node: u32) {
            let id = GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node));
            prop_assert_eq!(GlobalVertexId::from_bits(id.to_bits()), Some(id));
        }

        #[test]
        fn reserved_bits_are_refused(reserved in 1_u64..=u64::from(u16::MAX), low: u32) {
            prop_assert_eq!(GlobalVertexId::from_bits((reserved << 48) | u64::from(low)), None);
        }
    }

    #[test]
    fn displays_partition_and_node() {
        let id = GlobalVertexId::new(Vgp::new(7), NodeId::new(42));
        assert_eq!(id.to_string(), "7:42");
        assert_eq!(Vgp::new(7).to_string(), "vgp 7");
    }

    #[test]
    fn bits_order_by_partition_then_node() {
        let a = GlobalVertexId::new(Vgp::new(1), NodeId::new(u32::MAX));
        let b = GlobalVertexId::new(Vgp::new(2), NodeId::new(0));
        assert!(a < b, "partition first");
        assert!(a.to_bits() < b.to_bits(), "the bits order as the ids do");
    }
}
