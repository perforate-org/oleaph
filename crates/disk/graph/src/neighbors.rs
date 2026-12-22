//! A read of a vertex's neighbors, and what it finds, as they travel.
//!
//! ```text
//! neighbors = vertex u64 | label u16 | direction (1 out | 2 in | 3 undirected)
//! found     = 1 count u32 | vertex u64 * count | 2 refusal
//! ```
//!
//! `refusal` is as [`Answer`](crate::Answer) writes it.

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec::{DecodeError, Reader};

pub(crate) mod shown;

use self::shown::{Traced, Unshown};

use crate::answer::{Refusal, vertex};
use crate::id::{GlobalVertexId, Vgp};
use crate::memory::PAGE;
use crate::partitions::Partitions;

const OUTGOING: u8 = 1;
const INCOMING: u8 = 2;
const UNDIRECTED: u8 = 3;

const FOUND: u8 = 1;
const REFUSED: u8 = 2;

/// A read found more vertices than a `u32` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a read found more vertices than a u32 counts")]
#[non_exhaustive]
pub struct TooManyVertices;

/// The vertices at the other end of a vertex's edges of one label in one
/// direction: what [`Partitions::neighbors`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbors {
    vertex: GlobalVertexId,
    label: EdgeLabel,
    direction: Direction,
}

/// What a read of [`Neighbors`] found: the vertices, once for each
/// edge, or why it read none.
pub type Neighboring = Result<Vec<GlobalVertexId>, Refusal>;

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
        let vertex = vertex(reader)?;
        let label = EdgeLabel::new(reader.read::<u16>()?);
        let direction = match reader.read::<u8>()? {
            OUTGOING => Direction::Outgoing,
            INCOMING => Direction::Incoming,
            UNDIRECTED => Direction::Undirected,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(vertex, label, direction))
    }

    /// Appends what a read found, as the module docs write it.
    ///
    /// # Errors
    ///
    /// [`TooManyVertices`] when it found more than a `u32` counts;
    /// nothing is appended then.
    pub fn encode_found(found: &Neighboring, out: &mut Vec<u8>) -> Result<(), TooManyVertices> {
        match found {
            Ok(vertices) => {
                let count = u32::try_from(vertices.len()).map_err(|_| TooManyVertices)?;
                out.push(FOUND);
                out.extend_from_slice(&count.to_le_bytes());
                for vertex in vertices {
                    out.extend_from_slice(&vertex.to_bits().to_le_bytes());
                }
            }
            Err(refusal) => {
                out.push(REFUSED);
                refusal.encode(out);
            }
        }
        Ok(())
    }

    /// Takes what a read found off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`Neighbors::decode`].
    pub fn decode_found(reader: &mut Reader<'_>) -> Result<Neighboring, DecodeError> {
        Ok(match reader.read::<u8>()? {
            FOUND => {
                let count = reader.read::<u32>()?;
                // Each vertex takes eight bytes, so a count the input
                // cannot hold fails before anything is reserved for it.
                let mut vertices = Vec::with_capacity(
                    reader
                        .remaining()
                        .min(usize::try_from(count).unwrap_or(usize::MAX)),
                );
                for _ in 0..count {
                    vertices.push(vertex(reader)?);
                }
                Ok(vertices)
            }
            REFUSED => Err(Refusal::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use proptest::prelude::*;

    use super::*;
    use crate::answer::Failure;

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

    fn found() -> impl Strategy<Value = Neighboring> {
        prop_oneof![
            proptest::collection::vec(vertices(), 0..8).prop_map(Ok),
            any::<u16>().prop_map(|vgp| Err(Refusal::Unheld(Vgp::new(vgp)))),
            any::<u16>().prop_map(|vgp| Err(Refusal::Failed {
                vgp: Vgp::new(vgp),
                failure: Failure::Missing,
            })),
        ]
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
        fn what_a_read_found_comes_back_as_it_went(found in found()) {
            let mut out = Vec::new();
            prop_assert!(Neighbors::encode_found(&found, &mut out).is_ok(), "encoded");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Neighbors::decode_found(&mut reader), Ok(found));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _read = Neighbors::decode(&mut Reader::new(&bytes));
            let _found = Neighbors::decode_found(&mut Reader::new(&bytes));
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
        assert_eq!(
            Neighbors::decode_found(&mut Reader::new(&[9])),
            Err(DecodeError::Tag(9))
        );
    }
}
