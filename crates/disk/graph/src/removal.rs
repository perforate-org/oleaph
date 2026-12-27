//! What a shard does of the removal of a vertex with its edges, which may
//! lead to many shards: its part of a transaction across them.
//!
//! ```text
//! removal = vertex u64 | here | beyond
//! here, beyond = count u16 | vgp u16 * count, ascending
//! ```

use std::collections::BTreeSet;
use std::iter;
use std::num::TryFromIntError;

use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};

/// The most edges a vertex may have for one command to remove it: what a
/// replica does in a few tens of milliseconds, while nothing else applies.
pub const MOST_EDGES: u32 = 1 << 14;

/// The removal of a vertex, its labels, its properties and every edge at
/// it.
///
/// In the vertex's own partition its node goes; in each other partition an
/// edge joins it to, its ghost does, each with the edges at it. No edge is
/// named: those there are as the removal is carried out all go, which are
/// those there were as it was prepared, as every change to one of them is
/// [in its way](crate::EdgeIntents::contends). What is named is the partitions
/// ([`Self::vgps`]), and the shard of the vertex checks that none is left
/// out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    vertex: GlobalVertexId,
    here: BTreeSet<Vgp>,
    beyond: BTreeSet<Vgp>,
}

impl Removal {
    /// The removal of `vertex`, whose edges lead to vertices of the
    /// partitions `reach`, all of them and its own on one shard.
    #[must_use]
    pub fn new(vertex: GlobalVertexId, reach: impl IntoIterator<Item = Vgp>) -> Self {
        Self {
            vertex,
            here: reach.into_iter().chain([vertex.vgp()]).collect(),
            beyond: BTreeSet::new(),
        }
    }

    /// The part of it for a shard that holds, of its partitions, those
    /// `holds` says.
    #[must_use]
    pub fn share(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let (here, beyond) = self.reach().partition(|vgp| holds(*vgp));
        Self {
            vertex: self.vertex,
            here,
            beyond,
        }
    }

    /// The vertex.
    #[must_use]
    pub const fn vertex(&self) -> GlobalVertexId {
        self.vertex
    }

    /// The partitions the shard changes, ascending.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.here.iter().copied()
    }

    /// The partitions any shard changes.
    fn reach(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.here.iter().chain(&self.beyond).copied()
    }

    /// Whether some shard changes `vgp`.
    pub(crate) fn reaches(&self, vgp: Vgp) -> bool {
        self.here.contains(&vgp) || self.beyond.contains(&vgp)
    }

    /// Whether `other` and this are in each other's way: they are of one
    /// vertex, or an edge may join the two, which either would take.
    pub(crate) fn contends(&self, other: &Self) -> bool {
        self.reaches(other.vertex.vgp()) || other.reaches(self.vertex.vgp())
    }

    /// Appends the removal as the module docs write it.
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.vertex.to_bits().to_le_bytes());
        for vgps in [&self.here, &self.beyond] {
            // Partitions are numbered by a u16 and those of the slots are
            // fewer, so the count is one too.
            let count = u16::try_from(vgps.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&count.to_le_bytes());
            for vgp in vgps.iter().take(usize::from(count)) {
                out.extend_from_slice(&vgp.get().to_le_bytes());
            }
        }
    }

    /// Takes one removal off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set, or
    /// partitions out of order, and [`DecodeError::Truncated`] when the
    /// input ends inside it.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            vertex: GlobalVertexId::decode(reader)?,
            here: ascending(reader)?,
            beyond: ascending(reader)?,
        })
    }
}

/// The removals of one part of a transaction. Behind one pointer, as parts
/// travel inside commands and futures that grow with them, and most remove
/// no vertex.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Removals(Option<Box<Several>>);

/// One removal or more.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Several {
    first: Removal,
    others: Vec<Removal>,
}

impl From<Removal> for Removals {
    fn from(first: Removal) -> Self {
        let others = Vec::new();
        Self(Some(Box::new(Several { first, others })))
    }
}

impl Removals {
    /// None at all.
    pub(crate) const NONE: Self = Self(None);

    /// These, and `removal` after them.
    pub(crate) fn and(self, removal: Removal) -> Self {
        let Some(mut several) = self.0 else {
            return removal.into();
        };
        several.others.push(removal);
        Self(Some(several))
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Removal> {
        self.0
            .iter()
            .flat_map(|several| iter::once(&several.first).chain(&several.others))
    }

    /// Appends how many there are, a `u32`, and each.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
        out.extend_from_slice(&u32::try_from(self.iter().count())?.to_le_bytes());
        self.iter().for_each(|removal| removal.encode(out));
        Ok(())
    }

    /// Takes the removals off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`Removal::decode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Vec<Removal>, DecodeError> {
        let count = reader.read::<u32>()?;
        (0..count).map(|_| Removal::decode(reader)).collect()
    }
}

/// Takes partitions, ascending, off the front of `reader`.
fn ascending(reader: &mut Reader<'_>) -> Result<BTreeSet<Vgp>, DecodeError> {
    let count = reader.read::<u16>()?;
    let mut vgps = BTreeSet::new();
    for _ in 0..count {
        let vgp = Vgp::new(reader.read::<u16>()?);
        if vgps.last().is_some_and(|last| *last >= vgp) {
            return Err(DecodeError::Invalid);
        }
        let _new: bool = vgps.insert(vgp);
    }
    Ok(vgps)
}

#[cfg(test)]
pub(crate) mod tests {
    use lara_graph::NodeId;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    /// Shares of the removal of one of a few vertices.
    pub(crate) fn removals() -> impl Strategy<Value = Removal> {
        (0..4_u16, 0..2_u32, vec(0..4_u16, 0..3), 0..5_u16).prop_map(|(vgp, node, reach, held)| {
            let whole = Removal::new(vertex(vgp, node), reach.into_iter().map(Vgp::new));
            whole.share(|at| at.get() < held)
        })
    }

    proptest! {
        #[test]
        fn a_removal_comes_back_as_it_went(removal in removals()) {
            let mut out = Vec::new();
            removal.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Removal::decode(&mut reader), Ok(removal));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_to_what_encodes_so_or_fail(bytes in vec(any::<u8>(), 0..32)) {
            let mut reader = Reader::new(&bytes);
            if let Ok(removal) = Removal::decode(&mut reader) {
                let mut out = Vec::new();
                removal.encode(&mut out);
                prop_assert!(bytes.starts_with(&out), "one form");
            }
        }
    }

    #[test]
    fn partitions_out_of_order_are_refused() {
        for vgps in [[2_u16, 1], [1, 1]] {
            let mut out = Vec::new();
            out.extend_from_slice(&vertex(1, 0).to_bits().to_le_bytes());
            out.extend_from_slice(&2_u16.to_le_bytes());
            for vgp in vgps {
                out.extend_from_slice(&vgp.to_le_bytes());
            }
            out.extend_from_slice(&0_u16.to_le_bytes());
            let decoded = Removal::decode(&mut Reader::new(&out));
            assert_eq!(decoded, Err(DecodeError::Invalid));
        }
    }

    #[test]
    fn each_shard_changes_the_partitions_it_holds() {
        let whole = Removal::new(vertex(3, 0), [7, 1, 7].map(Vgp::new));
        let vgps = |removal: &Removal| removal.vgps().map(Vgp::get).collect::<Vec<_>>();
        assert_eq!(vgps(&whole), [1, 3, 7], "its own among them");
        let left = whole.share(|vgp| vgp.get() < 4);
        let right = whole.share(|vgp| vgp.get() >= 4);
        assert_eq!((vgps(&left), vgps(&right)), (vec![1, 3], vec![7]));
        assert!(left.reaches(Vgp::new(7)) && right.reaches(Vgp::new(1)));
        assert!(!left.reaches(Vgp::new(2)), "nor any other");
        assert_eq!(left.share(|_| true), whole, "of the whole again");
    }

    #[test]
    fn removals_an_edge_may_join_wait_for_each_other() {
        let removal = Removal::new(vertex(1, 0), [Vgp::new(2)]);
        let other = vertex(2, 0);
        let of = |at, reach: &[u16]| Removal::new(at, reach.iter().copied().map(Vgp::new));
        assert!(removal.contends(&removal), "of itself");
        assert!(removal.contends_either_way(&of(other, &[])), "its neighbor");
        assert!(removal.contends_either_way(&of(vertex(3, 0), &[1])));
        assert!(!removal.contends(&of(vertex(3, 0), &[2])), "apart");
    }

    impl Removal {
        fn contends_either_way(&self, other: &Self) -> bool {
            self.contends(other) && other.contends(self)
        }
    }
}
