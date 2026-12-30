//! Reads of a vertex whose callers know what they find, each a type of its
//! own.

use lara_graph::NodeLabel;

use crate::found::Found;
use crate::id::{Ends, GlobalVertexId};
use crate::read::{GraphRead, Neighbors};
use crate::removal::MOST_EDGES;
use crate::value::{AnyProperty, EdgeValue, PropertyValue};

/// A read whose caller knows what it finds.
pub trait Ask: Copy {
    /// What it finds.
    type Found;

    /// The read, as it travels.
    fn read(self) -> GraphRead;

    /// What it finds, of `found`; `None` when that is no answer to it.
    fn found(found: Found) -> Option<Self::Found>;

    /// How many edges it tells of, each by itself, when it finds `found`.
    fn edges(found: &Self::Found) -> usize;
}

/// Declares that `$ask` is the read `$read`, which finds a `$found`, and that
/// it tells of `$edges` when it finds `$told`.
macro_rules! asks {
    ($ask:ty, |$self:ident| $read:expr, $variant:ident($found:ty)) => {
        asks!($ask, |$self| $read, $variant($found), |_found| 0);
    };
    ($ask:ty, |$self:ident| $read:expr, $variant:ident($found:ty), |$told:ident| $edges:expr) => {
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

            fn edges($told: &$found) -> usize {
                $edges
            }
        }
    };
}

asks!(
    Neighbors,
    |self| GraphRead::Neighbors(self),
    Neighbors(Vec<GlobalVertexId>),
    |found| found.len()
);
asks!(
    EdgesDirected,
    |self| GraphRead::Edges(self.0),
    Edges(Vec<(GlobalVertexId, Option<EdgeValue>)>),
    |found| found.len()
);
asks!(Degree, |self| GraphRead::Degree(self.0), Degree(u32));
asks!(
    EdgesBetween,
    |self| GraphRead::Between(self.0),
    Between(Vec<Option<EdgeValue>>),
    |found| found.len()
);
asks!(
    PropertyOf,
    |self| GraphRead::Property(self.0, self.1),
    Property(Option<PropertyValue>)
);
asks!(
    PropertiesOf,
    |self| GraphRead::Properties(self.0),
    Properties(Vec<(AnyProperty, PropertyValue)>)
);
asks!(
    NodeLabels,
    |self| GraphRead::Labels(self.0),
    Labels(Vec<NodeLabel>)
);

asks!(
    Incident,
    |self| GraphRead::Incident(self.0, self.1),
    Incident(Vec<Ends>),
    |found| found.len()
);

/// A read whose caller learns what it asks for only as it runs, and tells
/// what was found by its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnyRead(GraphRead);

impl AnyRead {
    /// The read `read`, whatever it is of.
    #[must_use]
    pub const fn new(read: GraphRead) -> Self {
        Self(read)
    }
}

impl Ask for AnyRead {
    type Found = Found;

    fn read(self) -> GraphRead {
        self.0
    }

    fn found(found: Found) -> Option<Found> {
        Some(found)
    }

    fn edges(found: &Found) -> usize {
        found.edges()
    }
}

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

/// What a vertex has under each property that it has something under, by the
/// numbers of the properties, ascending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertiesOf(GlobalVertexId);

impl PropertiesOf {
    /// All that `vertex` has.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId) -> Self {
        Self(vertex)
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

/// A vertex's edges, whichever way they go and of every label, each once and
/// in no order: all of them, or as many as asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Incident(GlobalVertexId, u32);

impl Incident {
    /// `most` of the edges of `vertex`, or all it has.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId, most: u32) -> Self {
        Self(vertex, most)
    }

    /// Those that go with `vertex` when it is removed, and one more than may.
    #[must_use]
    pub const fn removing(vertex: GlobalVertexId) -> Self {
        Self::new(vertex, MOST_EDGES.saturating_add(1))
    }
}

#[cfg(test)]
mod tests {
    use super::{AnyRead, Ask as _, Degree};
    use crate::found::Found;
    use crate::id::GlobalVertexId;
    use crate::read::GraphRead;

    #[test]
    fn any_read_takes_whatever_was_found() {
        let vertex = GlobalVertexId::from_bits(7).unwrap();
        let read = GraphRead::Labels(vertex);
        assert_eq!(AnyRead::new(read).read(), read);
        assert_eq!(AnyRead::found(Found::Degree(2)), Some(Found::Degree(2)));
        assert_eq!(Degree::found(Found::Property(None)), None);
        let edges = AnyRead::edges(&Found::Neighbors(vec![vertex; 2]));
        assert_eq!(edges, 2, "each by itself");
    }
}
