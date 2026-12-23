//! What is read of a vertex and its edges, as it travels.
//!
//! ```text
//! neighbors = vertex u64 | label u16 | direction (1 out | 2 in | 3 undirected)
//! read = 1 neighbors                 the vertices at the other ends
//!      | 2 neighbors                 those, with what each edge carries
//!      | 3 neighbors                 how many edges there are
//!      | 4 from u64 | label u16 | to u64   what each edge between carries
//!      | 5 vertex u64 | property u16 | 6 vertex u64   its value; its labels
//! ```

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

pub mod found;
pub(crate) mod shown;

use self::found::Found;

use crate::id::{GlobalVertexId, Vgp};
use crate::intent::Ends;
use crate::value::{AnyProperty, EdgeValue, PropertyValue};

const OUTGOING: u8 = 1;
const INCOMING: u8 = 2;
const UNDIRECTED: u8 = 3;

const NEIGHBORS: u8 = 1;
const EDGES: u8 = 2;
const DEGREE: u8 = 3;
const BETWEEN: u8 = 4;
const PROPERTY: u8 = 5;
const LABELS: u8 = 6;

/// A read of one vertex, which one partition answers, whatever it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GraphRead {
    /// The vertices at the other end of its edges: [`Neighbors`].
    Neighbors(Neighbors),
    /// Those, each with what its edge carries: [`EdgesDirected`].
    Edges(Neighbors),
    /// How many edges it has: [`Degree`].
    Degree(Neighbors),
    /// What each edge from it to another vertex carries: [`EdgesBetween`].
    Between(Ends),
    /// What it has under a property: [`PropertyOf`].
    Property(GlobalVertexId, AnyProperty),
    /// Its labels: [`NodeLabels`].
    Labels(GlobalVertexId),
}

impl GraphRead {
    /// The vertex it reads.
    pub(crate) const fn vertex(&self) -> GlobalVertexId {
        match self {
            Self::Neighbors(of) | Self::Edges(of) | Self::Degree(of) => of.vertex,
            Self::Between(ends) => ends.from(),
            Self::Property(vertex, _) | Self::Labels(vertex) => *vertex,
        }
    }

    /// The partition that holds the vertex: where the read goes.
    #[must_use]
    pub const fn vgp(&self) -> Vgp {
        self.vertex().vgp()
    }

    /// Appends the read as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Neighbors(of) => of.encode(NEIGHBORS, out),
            Self::Edges(of) => of.encode(EDGES, out),
            Self::Degree(of) => of.encode(DEGREE, out),
            Self::Between(ends) => {
                out.push(BETWEEN);
                ends.encode(out);
            }
            Self::Property(vertex, property) => {
                out.push(PROPERTY);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
                out.extend_from_slice(&property.id().to_le_bytes());
            }
            Self::Labels(vertex) => {
                out.push(LABELS);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
        }
    }

    /// Takes one read off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a read or a direction this build does not
    /// know, [`DecodeError::Invalid`] for a vertex with a reserved bit set,
    /// and [`DecodeError::Truncated`] when the input ends inside the read.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NEIGHBORS => Self::Neighbors(Neighbors::decode(reader)?),
            EDGES => Self::Edges(Neighbors::decode(reader)?),
            DEGREE => Self::Degree(Neighbors::decode(reader)?),
            BETWEEN => Self::Between(Ends::decode(reader)?),
            PROPERTY => {
                let vertex = GlobalVertexId::decode(reader)?;
                Self::Property(vertex, AnyProperty::new(reader.read::<u16>()?))
            }
            LABELS => Self::Labels(GlobalVertexId::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// A read whose caller knows what it finds.
pub trait Ask: Copy {
    /// What it finds.
    type Found;

    /// The read, as it travels.
    fn read(self) -> GraphRead;

    /// What it finds, of `found`; `None` when that is no answer to it.
    fn found(found: Found) -> Option<Self::Found>;
}

/// Declares that `$ask` is the read `$read`, which finds a `$found`.
macro_rules! asks {
    ($ask:ty, |$self:ident| $read:expr, $variant:ident($found:ty)) => {
        impl Ask for $ask {
            type Found = $found;

            fn read($self) -> GraphRead {
                $read
            }

            fn found(found: Found) -> Option<$found> {
                if let Found::$variant(found) = found {
                    Some(found)
                } else {
                    None
                }
            }
        }
    };
}

asks!(
    Neighbors,
    |self| GraphRead::Neighbors(self),
    Neighbors(Vec<GlobalVertexId>)
);
asks!(
    EdgesDirected,
    |self| GraphRead::Edges(self.0),
    Edges(Vec<(GlobalVertexId, Option<EdgeValue>)>)
);
asks!(Degree, |self| GraphRead::Degree(self.0), Degree(u32));
asks!(
    EdgesBetween,
    |self| GraphRead::Between(self.0),
    Between(Vec<Option<EdgeValue>>)
);
asks!(
    PropertyOf,
    |self| GraphRead::Property(self.0, self.1),
    Property(Option<PropertyValue>)
);
asks!(
    NodeLabels,
    |self| GraphRead::Labels(self.0),
    Labels(Vec<NodeLabel>)
);

/// The vertices [`Neighbors`] finds, each with what its edge carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgesDirected(Neighbors);

impl EdgesDirected {
    /// The edges to `neighbors`.
    #[must_use]
    pub const fn new(neighbors: Neighbors) -> Self {
        Self(neighbors)
    }
}

/// How many vertices [`Neighbors`] finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Degree(Neighbors);

impl Degree {
    /// The count of `neighbors`.
    #[must_use]
    pub const fn new(neighbors: Neighbors) -> Self {
        Self(neighbors)
    }
}

/// What each edge between two vertices carries, the least first; none when
/// there is no such edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgesBetween(Ends);

impl EdgesBetween {
    /// The edges `ends`.
    #[must_use]
    pub const fn new(ends: Ends) -> Self {
        Self(ends)
    }
}

/// What a vertex has under a property, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertyOf(GlobalVertexId, AnyProperty);

impl PropertyOf {
    /// What `vertex` has under `property`.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId, property: AnyProperty) -> Self {
        Self(vertex, property)
    }
}

/// A vertex's labels, ascending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeLabels(GlobalVertexId);

impl NodeLabels {
    /// The labels of `vertex`.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId) -> Self {
        Self(vertex)
    }
}

/// The vertices at the other end of a vertex's edges of one label in one
/// direction, once for each edge, in its graph's order.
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

    /// Appends `tag`, then these as the module docs write them.
    fn encode(&self, tag: u8, out: &mut Vec<u8>) {
        out.push(tag);
        out.extend_from_slice(&self.vertex.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.id().to_le_bytes());
        out.push(match self.direction {
            Direction::Outgoing => OUTGOING,
            Direction::Incoming => INCOMING,
            Direction::Undirected => UNDIRECTED,
        });
    }

    /// Takes them off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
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

    fn reads() -> impl Strategy<Value = GraphRead> {
        let neighbors = || {
            let directions = prop_oneof![
                Just(Direction::Outgoing),
                Just(Direction::Incoming),
                Just(Direction::Undirected),
            ];
            (vertices(), any::<u16>(), directions).prop_map(|(vertex, label, direction)| {
                Neighbors::new(vertex, EdgeLabel::new(label), direction)
            })
        };
        let ends = (vertices(), any::<u16>(), vertices())
            .prop_map(|(from, label, to)| Ends::new(from, EdgeLabel::new(label), to));
        prop_oneof![
            neighbors().prop_map(GraphRead::Neighbors),
            neighbors().prop_map(GraphRead::Edges),
            neighbors().prop_map(GraphRead::Degree),
            ends.prop_map(GraphRead::Between),
            (vertices(), any::<u16>())
                .prop_map(|(vertex, id)| GraphRead::Property(vertex, AnyProperty::new(id))),
            vertices().prop_map(GraphRead::Labels),
        ]
    }

    proptest! {
        #[test]
        fn a_read_comes_back_as_it_went(read in reads()) {
            let mut out = Vec::new();
            read.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(GraphRead::decode(&mut reader), Ok(read));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _read = GraphRead::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn unknown_tags_are_refused() {
        let decode = |bytes: &[u8]| GraphRead::decode(&mut Reader::new(bytes));
        assert_eq!(decode(&[9]), Err(DecodeError::Tag(9)), "of a read");
        let mut out = vec![NEIGHBORS];
        out.extend_from_slice(&0_u64.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.push(9);
        assert_eq!(decode(&out), Err(DecodeError::Tag(9)), "of a direction");
    }
}
