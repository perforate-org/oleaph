//! Room for the edges that parts of transactions promise: a shard adds
//! them only once told of the commit, when it can no longer refuse.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Error, Graph, NodeId};

use crate::id::{GlobalVertexId, Vgp};
use crate::intent::{Act, EdgeIntent};
use crate::value::{EdgeType, EdgeValue};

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

/// An edge to be added, at one of its ends in one graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ending {
    /// The partition that names the graph, its first. The vertex is a ghost
    /// there when its own partition is of another graph.
    vgp: Vgp,
    vertex: GlobalVertexId,
    key: Key,
    /// Those looked at come before those promised.
    standing: Standing,
}

/// Whether an edge to be added is looked at, or was before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    Asked,
    Promised,
}

/// Edges to be added to graphs, each at each of its ends in each graph
/// it is kept in.
#[derive(Debug, Default)]
pub(super) struct Endings {
    /// Those at one vertex in a graph together, and of these those of one
    /// key.
    all: Vec<Ending>,
    /// What those of a label in a graph carry, each type once.
    carried: BTreeMap<(Vgp, u16), Vec<Option<EdgeType>>>,
}

impl Endings {
    /// The edges that `asked` adds, beside those that `promised` does, each in
    /// the graphs that `homes` says its ends live in, by name. One that removes an
    /// edge makes no room for certain, and needs none.
    pub(super) fn of<'a>(
        asked: impl IntoIterator<Item = &'a EdgeIntent>,
        promised: impl IntoIterator<Item = &'a EdgeIntent>,
        homes: impl Fn(&EdgeIntent) -> BTreeSet<Vgp>,
    ) -> Self {
        let mut endings = Self::default();
        for intent in asked {
            endings.note(intent, homes(intent), Standing::Asked);
        }
        for intent in promised {
            endings.note(intent, homes(intent), Standing::Promised);
        }
        endings.all.sort_unstable();
        endings
    }

    fn note(&mut self, intent: &EdgeIntent, homes: BTreeSet<Vgp>, standing: Standing) {
        let Act::Link(value, _) = intent.act() else {
            return;
        };
        let ends = intent.ends();
        let label = ends.label().id();
        let of = value.as_ref().map(EdgeValue::value_type);
        for vgp in homes {
            let types = match standing {
                Standing::Asked => Some(self.carried.entry((vgp, label)).or_default()),
                // It is in the way only of those looked at.
                Standing::Promised => self.carried.get_mut(&(vgp, label)),
            };
            if let Some(types) = types
                && !types.contains(&of)
            {
                types.push(of);
            }
            let ends = [(ends.from(), true), (ends.to(), false)];
            self.all.extend(ends.map(|(vertex, leaves)| Ending {
                vgp,
                vertex,
                key: (label, leaves),
                standing,
            }));
        }
    }

    /// The type of what the edges of each label looked at carry in each
    /// partition, or none: `None` where some of a label carry what others do
    /// not.
    pub(super) fn carried(
        &self,
    ) -> impl Iterator<Item = (Vgp, EdgeLabel, Option<Option<EdgeType>>)> + '_ {
        self.carried.iter().map(|((vgp, label), types)| {
            let of = <[_; 1]>::try_from(types.as_slice()).ok();
            (*vgp, EdgeLabel::new(*label), of.map(|[of]| of))
        })
    }

    /// The vertices where those of `label` looked at end in `vgp`.
    pub(super) fn asked(
        &self,
        vgp: Vgp,
        label: EdgeLabel,
    ) -> impl Iterator<Item = GlobalVertexId> + '_ {
        let of = move |at: &&Ending| (at.vgp, at.key.0) == (vgp, label.id());
        let all = self.all.iter().filter(of);
        all.filter(|at| at.standing == Standing::Asked)
            .map(|at| at.vertex)
    }

    /// The edges at each vertex in each partition where one looked at ends.
    pub(super) fn by_vertex(&self) -> impl Iterator<Item = AtVertex<'_>> {
        let by = |one: &Ending, next: &Ending| (one.vgp, one.vertex) == (next.vgp, next.vertex);
        self.all.chunk_by(by).filter_map(|all| {
            let asked = all.iter().find(|of| of.standing == Standing::Asked)?;
            Some(AtVertex {
                vgp: asked.vgp,
                vertex: asked.vertex,
                all,
            })
        })
    }
}

/// The edges to be added at one vertex in one partition.
#[derive(Debug, Clone, Copy)]
pub(super) struct AtVertex<'a> {
    vgp: Vgp,
    vertex: GlobalVertexId,
    all: &'a [Ending],
}

impl AtVertex<'_> {
    /// The partition that names the graph.
    pub(super) const fn vgp(self) -> Vgp {
        self.vgp
    }

    /// The vertex, which may be of another graph and a ghost in this one.
    pub(super) const fn vertex(self) -> GlobalVertexId {
        self.vertex
    }

    /// Checks that `seat` in `graph` has room for them all.
    ///
    /// # Errors
    ///
    /// What the graph might say once the node is full.
    pub(super) fn check<M: Memory>(self, graph: &Graph<M>, seat: Seat) -> Result<(), Error> {
        let by_key = || self.all.chunk_by(|one, next| one.key == next.key);
        let distinct = by_key().count();
        for alike in by_key() {
            let asked = alike.first().filter(|of| of.standing == Standing::Asked);
            let Some(Ending { key, .. }) = asked else {
                continue;
            };
            let room = match seat {
                Seat::Node(node) => Room::of(graph, node, *key),
                Seat::Ghost => BARE,
                Seat::Added => Room::of_a_new_one(*key),
            };
            if exceeds(distinct, room.keys) {
                return Err(Error::TooManyKeys);
            }
            if exceeds(alike.len(), room.edges) {
                return Err(Error::BucketFull);
            }
        }
        Ok(())
    }
}

/// What stands for a vertex in a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seat {
    /// This node.
    Node(NodeId),
    /// A ghost to be made.
    Ghost,
    /// A vertex to be added.
    Added,
}

impl Room {
    /// The room for edges of `key` at a vertex with none.
    fn of_a_new_one(key: Key) -> Self {
        let mut graph: Graph = Graph::new();
        let node = graph.add_node();
        node.map_or(BARE, |node| Self::of(&graph, node, key))
    }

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

    use super::{BARE, Endings, Seat, exceeds};
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::intent::EdgeIntent;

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
        let graph = Graph::new();
        let beside = |count| {
            let intent = EdgeIntent::link(ends);
            let promised = std::iter::repeat_n(&intent, count);
            let endings = Endings::of([&intent], promised, |of| of.vgps().collect());
            endings
                .by_vertex()
                .try_for_each(|at| at.check(&graph, Seat::Ghost))
        };
        let last = edges.checked_sub(1).unwrap();
        assert_eq!(beside(last), Ok(()));
        assert_eq!(beside(edges), Err(Error::BucketFull));
    }

    #[test]
    fn those_asked_for_are_told_from_those_promised() {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(0));
        let label = EdgeLabel::new(1);
        let link = |from, to| EdgeIntent::link(Ends::new(vertex(from), label, vertex(to)));
        let home = |_: &EdgeIntent| [Vgp::new(0)].into();
        let endings = Endings::of(&[link(0, 1)], &[link(2, 3)], home);
        let asked = |vgp, of| endings.asked(vgp, of).collect::<Vec<_>>();
        assert_eq!(asked(Vgp::new(0), label), [vertex(0), vertex(1)]);
        assert_eq!(asked(Vgp::new(1), label), [], "elsewhere");
        assert_eq!(asked(Vgp::new(0), EdgeLabel::new(2)), [], "another label");
    }

    #[test]
    fn room_is_enough_for_as_many() {
        assert!(!exceeds(3, 3));
        assert!(exceeds(4, 3));
        assert!(exceeds(usize::MAX, u32::MAX));
    }
}
