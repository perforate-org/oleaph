//! The changes a replica applies to the partitions it holds, and how they
//! are written in a log.

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};

const ADD_NODE: u8 = 1;
const ADD_EDGE: u8 = 2;
const REMOVE_EDGE: u8 = 3;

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
    /// An edge, alongside any it already has with the same ends and label.
    AddEdge(Ends),
    /// One edge with these ends and label, if there is one.
    RemoveEdge(Ends),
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

    /// The partitions of its ends: the lower, and the higher if it differs.
    fn vgps(self) -> (Vgp, Option<Vgp>) {
        let (from, to) = (self.from.vgp(), self.to.vgp());
        (from.min(to), (from != to).then(|| from.max(to)))
    }

    fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.to_le_bytes());
        out.extend_from_slice(&self.to.to_bits().to_le_bytes());
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = vertex(reader)?;
        let label = reader.read::<u16>()?;
        let to = vertex(reader)?;
        Ok(Self { from, label, to })
    }
}

impl Change {
    /// The partitions it changes, each once, ascending.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
        let (first, second) = match self {
            Self::AddNode { vgp, .. } => (*vgp, None),
            Self::AddEdge(ends) | Self::RemoveEdge(ends) => ends.vgps(),
        };
        core::iter::once(first).chain(second)
    }

    /// Appends the change to `out`.
    ///
    /// ```text
    /// AddNode:    1 | vgp u16 | count u32 | label u16 * count
    /// AddEdge:    2 | from u64 | label u16 | to u64
    /// RemoveEdge: 3 | from u64 | label u16 | to u64
    /// ```
    ///
    /// # Errors
    ///
    /// [`TooManyLabels`] when a vertex is given more labels than a `u32`
    /// counts; nothing is appended then.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooManyLabels> {
        match self {
            Self::AddNode { vgp, labels } => {
                let count = u32::try_from(labels.len()).map_err(|_| TooManyLabels)?;
                out.push(ADD_NODE);
                out.extend_from_slice(&vgp.get().to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                for label in labels {
                    out.extend_from_slice(&label.id().to_le_bytes());
                }
            }
            Self::AddEdge(ends) => {
                out.push(ADD_EDGE);
                ends.encode(out);
            }
            Self::RemoveEdge(ends) => {
                out.push(REMOVE_EDGE);
                ends.encode(out);
            }
        }
        Ok(())
    }

    /// Takes one change off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a change this build does not know,
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
    /// [`DecodeError::Truncated`] when the input ends inside the change.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ADD_NODE => {
                let vgp = Vgp::new(reader.read::<u16>()?);
                let count = reader.read::<u32>()?;
                // Each label takes two bytes, so a count the input cannot
                // hold fails before anything is reserved for it.
                let mut labels = Vec::with_capacity(
                    reader
                        .remaining()
                        .min(usize::try_from(count).unwrap_or(usize::MAX)),
                );
                for _ in 0..count {
                    labels.push(NodeLabel::new(reader.read::<u16>()?));
                }
                Ok(Self::AddNode { vgp, labels })
            }
            ADD_EDGE => Ok(Self::AddEdge(Ends::decode(reader)?)),
            REMOVE_EDGE => Ok(Self::RemoveEdge(Ends::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A vertex given more labels than a `u32` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a vertex is given more labels than a u32 counts")]
#[non_exhaustive]
pub struct TooManyLabels;

fn vertex(reader: &mut Reader<'_>) -> Result<GlobalVertexId, DecodeError> {
    GlobalVertexId::from_bits(reader.read::<u64>()?).ok_or(DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lara_graph::NodeId;
    use proptest::prelude::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (any::<u16>(), any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn ends() -> impl Strategy<Value = Ends> {
        (vertices(), any::<u16>(), vertices())
            .prop_map(|(from, label, to)| Ends::new(from, EdgeLabel::new(label), to))
    }

    fn changes() -> impl Strategy<Value = Change> {
        prop_oneof![
            (any::<u16>(), proptest::collection::vec(any::<u16>(), 0..8)).prop_map(
                |(vgp, labels)| Change::AddNode {
                    vgp: Vgp::new(vgp),
                    labels: labels.into_iter().map(NodeLabel::new).collect(),
                }
            ),
            ends().prop_map(Change::AddEdge),
            ends().prop_map(Change::RemoveEdge),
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
}
