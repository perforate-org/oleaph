//! Room for the edges that parts of transactions promise: a shard adds
//! them only once told of the commit, when it can no longer refuse.

use std::collections::BTreeSet;

use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Error, Graph, NodeId};

use crate::change::intent::Ends;
use crate::id::GlobalVertexId;

/// What a node with no edges takes for certain: less than lara-graph says
/// of one, so that a ghost not made yet has room for as much.
const BARE: Room = Room {
    keys: 500,
    edges: 50_000,
};

/// What a node takes more, for certain.
#[derive(Debug, Clone, Copy)]
struct Room {
    /// Labels of edges, each in one direction.
    keys: u32,
    /// Edges of one label in one direction.
    edges: u32,
}

/// The label of an edge at one of its ends, and whether it leaves there.
type Key = (u16, bool);

/// The end of `ends` that is `vertex`, as its node keeps the edge: as an
/// edge that leaves, one that enters, or both.
fn keys(ends: Ends, vertex: GlobalVertexId) -> impl Iterator<Item = Key> {
    [(ends.from(), true), (ends.to(), false)]
        .into_iter()
        .filter(move |(end, _)| *end == vertex)
        .map(move |(_, leaves)| (ends.label().id(), leaves))
}

/// The edges to add at one vertex in a partition, one among them now.
#[derive(Debug)]
pub(super) struct Adding {
    /// What the one keeps there: two of a loop, none if it ends elsewhere.
    one: Vec<Key>,
    /// What all of them do.
    all: Vec<Key>,
}

impl Adding {
    /// Those of `ends` and `beside` that end at `vertex`, `ends` the one to
    /// add now.
    pub(super) fn at(
        vertex: GlobalVertexId,
        ends: Ends,
        beside: impl Iterator<Item = Ends>,
    ) -> Self {
        Self {
            one: keys(ends, vertex).collect(),
            all: beside
                .chain([ends])
                .flat_map(|ends| keys(ends, vertex))
                .collect(),
        }
    }

    /// Checks that `node` of `graph`, or a ghost to be made, has room for
    /// them.
    ///
    /// # Errors
    ///
    /// What the graph might say once the node is full.
    pub(super) fn check<M: Memory>(
        &self,
        graph: &Graph<M>,
        node: Option<NodeId>,
    ) -> Result<(), Error> {
        let distinct = self.all.iter().collect::<BTreeSet<_>>().len();
        for key in &self.one {
            let room = node.map_or(BARE, |node| Room::of(graph, node, *key));
            if exceeds(distinct, room.keys) {
                return Err(Error::TooManyKeys);
            }
            let alike = self.all.iter().filter(|other| *other == key).count();
            if exceeds(alike, room.edges) {
                return Err(Error::BucketFull);
            }
        }
        Ok(())
    }
}

impl Room {
    /// The room at `node` of `graph` for edges of `key`.
    fn of<M: Memory>(graph: &Graph<M>, node: NodeId, (label, leaves): Key) -> Self {
        let label: EdgeLabel = EdgeLabel::new(label);
        let direction = if leaves {
            Direction::Outgoing
        } else {
            Direction::Incoming
        };
        Self {
            keys: graph.label_room(node),
            edges: graph.edge_room(node, label, direction),
        }
    }
}

/// Whether `count` is more than `room`.
fn exceeds(count: usize, room: u32) -> bool {
    u32::try_from(count).map_or(true, |count| count > room)
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, Error, Graph, NodeId};

    use super::{Adding, BARE, exceeds};
    use crate::change::intent::Ends;
    use crate::id::{GlobalVertexId, Vgp};

    #[test]
    fn a_ghost_not_made_yet_has_the_room_counted_on() {
        let mut graph = Graph::new();
        let node = graph.add_node().unwrap();
        let label: EdgeLabel = EdgeLabel::new(0);
        assert!(graph.label_room(node) >= BARE.keys);
        assert!(graph.edge_room(node, label, Direction::Outgoing) >= BARE.edges);
    }

    #[test]
    fn edges_of_one_label_run_out_of_room_too() {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(0));
        let ends = Ends::new(vertex(0), EdgeLabel::new(1), vertex(1));
        let edges = usize::try_from(BARE.edges).unwrap();
        let beside = |count| Adding::at(vertex(0), ends, std::iter::repeat_n(ends, count));
        let graph = Graph::new();
        let last = edges.checked_sub(1).unwrap();
        assert_eq!(beside(last).check(&graph, None), Ok(()));
        assert_eq!(beside(edges).check(&graph, None), Err(Error::BucketFull));
    }

    #[test]
    fn room_is_enough_for_as_many() {
        assert!(!exceeds(3, 3));
        assert!(exceeds(4, 3));
        assert!(exceeds(usize::MAX, u32::MAX));
    }
}
