//! A read of a vertex's neighbors, as it travels.
//!
//! ```text
//! neighbors = vertex u64 | label u16 | direction (1 out | 2 in | 3 undirected)
//! ```

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec::{DecodeError, Reader};

pub mod found;
pub(crate) mod shown;

use self::found::Neighboring;
use self::shown::{Traced, Unshown};

use crate::answer::Refusal;
use crate::id::{GlobalVertexId, Vgp};
use crate::memory::PAGE;
use crate::partitions::Partitions;

const OUTGOING: u8 = 1;
const INCOMING: u8 = 2;
const UNDIRECTED: u8 = 3;

/// The vertices at the other end of a vertex's edges of one label in one
/// direction: what [`Partitions::neighbors`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbors {
    vertex: GlobalVertexId,
    label: EdgeLabel,
    direction: Direction,
}

impl Neighbors {
    /// The neighbors of `vertex` along its edges of `label` in
    /// `direction`.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId, label: EdgeLabel, direction: Direction) -> Self {
        Self {
            vertex,
            label,
            direction,
        }
    }

    /// The vertex whose neighbors it reads.
    pub(crate) const fn vertex(&self) -> GlobalVertexId {
        self.vertex
    }

    /// The label of the edges it follows.
    pub(crate) const fn label(&self) -> EdgeLabel {
        self.label
    }

    /// The direction it follows them in.
    pub(crate) const fn direction(&self) -> Direction {
        self.direction
    }

    /// The partition that holds the vertex: where the read goes.
    #[must_use]
    pub const fn vgp(&self) -> Vgp {
        self.vertex.vgp()
    }

    /// Reads them in `partitions`.
    ///
    /// # Errors
    ///
    /// Why the partitions read none, as [`Partitions::neighbors`] says.
    pub fn read(&self, partitions: &Partitions) -> Neighboring {
        partitions
            .neighbors(self.vertex, self.label, self.direction)
            .map_err(Refusal::from)
    }

    /// Reads them in `partitions` as [`Neighbors::read`] does, noting
    /// the pages of the vertex's partition it reads; `None` when the
    /// partition is not held, which no page shows.
    #[must_use]
    pub(crate) fn trace(&self, partitions: &Partitions) -> Option<Traced> {
        shown::trace(self, partitions)
    }

    /// Runs the read on `pages` alone, the pages a replica showed of the
    /// vertex's partition, which holds `count` pages: what the replica
    /// found, if `pages` are what it read.
    ///
    /// # Errors
    ///
    /// [`Unshown`] when the read reaches for a page it was not shown.
    pub(crate) fn read_shown(
        &self,
        count: u32,
        pages: impl IntoIterator<Item = (u32, [u8; PAGE])>,
    ) -> Result<Neighboring, Unshown> {
        shown::read_shown(self, count, pages)
    }

    /// Appends the read as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.vertex.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.id().to_le_bytes());
        out.push(match self.direction {
            Direction::Outgoing => OUTGOING,
            Direction::Incoming => INCOMING,
            Direction::Undirected => UNDIRECTED,
        });
    }

    /// Takes one read off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a direction this build does not know,
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
    /// [`DecodeError::Truncated`] when the input ends inside the read.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let vertex = GlobalVertexId::decode(reader)?;
        let label = EdgeLabel::new(reader.read::<u16>()?);
        let direction = match reader.read::<u8>()? {
            OUTGOING => Direction::Outgoing,
            INCOMING => Direction::Incoming,
            UNDIRECTED => Direction::Undirected,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(vertex, label, direction))
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use proptest::prelude::*;

    use super::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (any::<u16>(), any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn reads() -> impl Strategy<Value = Neighbors> {
        let directions = prop_oneof![
            Just(Direction::Outgoing),
            Just(Direction::Incoming),
            Just(Direction::Undirected),
        ];
        (vertices(), any::<u16>(), directions).prop_map(|(vertex, label, direction)| {
            Neighbors::new(vertex, EdgeLabel::new(label), direction)
        })
    }

    proptest! {
        #[test]
        fn a_read_comes_back_as_it_went(read in reads()) {
            let mut out = Vec::new();
            read.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Neighbors::decode(&mut reader), Ok(read));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _read = Neighbors::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn a_read_finds_the_other_ends_or_says_why_not() {
        let mut partitions = Partitions::default();
        let mut add = |vgp| match partitions.apply(&crate::Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        }) {
            Ok(crate::Applied::Added(vertex)) => Some(vertex),
            _ => None,
        };
        let (Some(from), Some(to)) = (add(1), add(1)) else {
            panic!("vertices added");
        };
        let label = EdgeLabel::new(3);
        assert!(
            partitions
                .apply(&crate::Change::AddEdge(crate::Ends::new(from, label, to)))
                .is_ok(),
            "linked"
        );
        let read = Neighbors::new(from, label, Direction::Outgoing);
        assert_eq!(read.vgp(), Vgp::new(1));
        assert_eq!(read.read(&partitions), Ok(vec![to]), "found");
        let back = Neighbors::new(to, label, Direction::Incoming);
        assert_eq!(back.read(&partitions), Ok(vec![from]), "found back");
        let elsewhere = GlobalVertexId::new(Vgp::new(2), NodeId::new(0));
        assert_eq!(
            Neighbors::new(elsewhere, label, Direction::Outgoing).read(&partitions),
            Err(Refusal::Unheld(Vgp::new(2))),
            "not held here"
        );
    }

    #[test]
    fn unknown_tags_are_refused() {
        let mut out = Vec::new();
        out.extend_from_slice(&0_u64.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.push(9);
        assert_eq!(
            Neighbors::decode(&mut Reader::new(&out)),
            Err(DecodeError::Tag(9))
        );
    }
}
