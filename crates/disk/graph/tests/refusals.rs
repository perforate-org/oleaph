//! What a change that fails leaves behind, and what makes two sets of
//! partitions the same.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::cell::Cell;

use lara_graph::memory::{GrowFailed, Memory};
use lara_graph::{Direction, EdgeLabel, NodeId};

use oleaph_graph::{
    Applied, Change, EdgeIntent, EdgeIntents, Ends, Error, GHOST, GlobalVertexId, Partitions,
    Place, SharedMemory, Vgp,
};

thread_local! {
    /// Whether a memory may grow, for every memory on this thread.
    static GROWS: Cell<bool> = const { Cell::new(true) };
}

/// A memory that stops growing when this thread says so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Capped(SharedMemory);

impl Memory for Capped {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn grow(&mut self, pages: u64) -> Result<u64, GrowFailed> {
        if GROWS.get() {
            self.0.grow(pages)
        } else {
            Err(GrowFailed::new(self.size(), pages))
        }
    }

    fn read(&self, offset: u64, buf: &mut [u8]) {
        self.0.read(offset, buf);
    }

    fn write(&mut self, offset: u64, buf: &[u8]) {
        self.0.write(offset, buf);
    }

    fn slice(&self, offset: u64, len: usize) -> Option<&[u8]> {
        self.0.slice(offset, len)
    }
}

fn add<M: Memory + Default + Clone>(partitions: &mut Partitions<M>, vgp: u32) -> GlobalVertexId {
    let applied = partitions
        .apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        })
        .unwrap();
    if let Applied::Added(vertex) = applied {
        Some(vertex)
    } else {
        None
    }
    .unwrap()
}

/// Two partitions with a neighbor each: the one that holds more is worth
/// less.
#[test]
fn a_vertex_goes_to_the_emptier_partition_of_two_as_near() {
    let mut partitions = Partitions::<SharedMemory>::default();
    partitions.cover(Vec::new());
    let _first = add(&mut partitions, 1);
    let place = Place::near([1, 2].map(Vgp::new), Vgp::new(1));
    let labels = Vec::new();
    let applied = partitions.apply(&Change::PlaceNode { place, labels });
    assert!(
        matches!(applied, Ok(Applied::Added(vertex)) if vertex.vgp() == Vgp::new(2)),
        "nothing is there yet: {applied:?}"
    );
}

/// How many vertices of others have a node in `vgp`, which has a vertex: one
/// more says which it adds next.
fn ghosts<M: Memory + Clone>(partitions: &Partitions<M>, vgp: u32) -> usize {
    partitions
        .graph(Vgp::new(vgp))
        .map_or(0, |graph| graph.nodes_with_label(GHOST).skip(1).count())
}

/// Edges from one vertex to many in another partition, until a memory is
/// full: the edge that fails leaves no ghost behind on either side.
#[test]
fn an_edge_that_fails_leaves_no_ghost() {
    for (from, to) in [(0, 1), (1, 0)] {
        GROWS.set(true);
        let mut partitions = Partitions::<Capped>::default();
        partitions.cover(Vec::new());
        let hub = add(&mut partitions, from);
        let others: Vec<GlobalVertexId> = (0..4096).map(|_| add(&mut partitions, to)).collect();
        GROWS.set(false);
        let follows = EdgeLabel::new(0);
        let mut made = 0_usize;
        let failed = others.iter().find_map(|&other| {
            match partitions.apply(&Change::AddEdge(Ends::new(hub, follows, other))) {
                Ok(_) => {
                    made = made.saturating_add(1);
                    None
                }
                Err(error) => Some(error),
            }
        });
        assert!(
            matches!(failed, Some(Error::Graph { .. })),
            "a memory fills: {failed:?}"
        );
        assert_eq!(ghosts(&partitions, from), made, "one ghost per edge made");
        assert_eq!(
            ghosts(&partitions, to),
            usize::from(made > 0),
            "the hub's ghost"
        );
    }
}

/// Vertices added until a memory is full: the one that fails leaves no node
/// behind, whichever of the two that a partition's first takes did not fit.
#[test]
fn a_vertex_that_fails_leaves_no_node() {
    for before in 0..4 {
        GROWS.set(true);
        let mut partitions = Partitions::<Capped>::default();
        for _ in 0..=before {
            let _vertex = add(&mut partitions, 0);
        }
        GROWS.set(false);
        let nodes = |of: &Partitions<Capped>| of.graph(Vgp::new(0)).unwrap().live_node_count();
        let failed = (1..100_000).map(Vgp::new).find_map(|vgp| {
            let had = nodes(&partitions);
            let labels = Vec::new();
            let added = partitions.apply(&Change::AddNode { vgp, labels });
            added.err().map(|_| (vgp, had))
        });
        let (vgp, had) = failed.unwrap();
        assert_eq!(nodes(&partitions), had, "after {before}");
        GROWS.set(true);
        let vertex = add(&mut partitions, vgp.get());
        assert_eq!(
            vertex,
            GlobalVertexId::new(vgp, NodeId::new(0)),
            "its number is given again"
        );
    }
}

/// Many edges added at once until a memory is full: each is at both its ends
/// or at neither, only those that are made are told of, and no ghost is left
/// of the others.
#[test]
fn edges_added_together_that_fail_are_at_neither_end() {
    for (from, to) in [(0, 1), (1, 0)] {
        GROWS.set(true);
        let mut partitions = Partitions::<Capped>::default();
        partitions.cover(Vec::new());
        let hub = add(&mut partitions, from);
        let others: Vec<GlobalVertexId> = (0..4096).map(|_| add(&mut partitions, to)).collect();
        GROWS.set(false);
        let follows = EdgeLabel::new(0);
        let link = |&other| EdgeIntent::link(Ends::new(hub, follows, other));
        let part: EdgeIntents = others.iter().map(link).collect();
        let mut made = Vec::new();
        partitions.carry_out_edges(&part, |edge, effect| {
            assert_eq!(effect.applied(), Applied::Linked);
            made.push(edge.ends().to());
        });
        assert!(made.len() < others.len(), "a memory fills");
        let mut found = partitions
            .neighbors(hub, follows, Direction::Outgoing)
            .unwrap();
        found.sort_unstable();
        made.sort_unstable();
        assert_eq!(found, made, "at the hub");
        let entered = |other: &&GlobalVertexId| {
            let entering = partitions.degree(**other, follows, Direction::Incoming);
            entering == Ok(1)
        };
        let entered: Vec<GlobalVertexId> = others.iter().filter(entered).copied().collect();
        assert_eq!(entered, made, "at the others");
        assert_eq!(ghosts(&partitions, from), made.len(), "one for each made");
        assert_eq!(ghosts(&partitions, to), usize::from(!made.is_empty()));
    }
}

/// As many edges between two vertices as fit: one that fails takes none of
/// those like it along, at either end.
#[test]
fn edges_alike_that_fail_leave_the_others() {
    const BATCHES: u32 = 5;
    for vgps in [[0, 1], [1, 0]] {
        GROWS.set(true);
        let mut partitions = Partitions::<Capped>::default();
        partitions.cover(Vec::new());
        let [a, b] = vgps.map(|vgp| add(&mut partitions, vgp));
        let ends = Ends::new(a, EdgeLabel::new(0), b);
        let mut made = 0_u32;
        for batch in 0..BATCHES {
            GROWS.set(batch == 0);
            let part: EdgeIntents = (0..16_384).map(|_| EdgeIntent::link(ends)).collect();
            partitions.carry_out_edges(&part, |_, _| made = made.saturating_add(1));
        }
        assert!(
            (16_384..BATCHES * 16_384).contains(&made),
            "a memory fills: {made}"
        );
        let degree = |vertex, direction| partitions.degree(vertex, ends.label(), direction);
        assert_eq!(degree(a, Direction::Outgoing), Ok(made));
        assert_eq!(degree(b, Direction::Incoming), Ok(made));
    }
}

/// The edges to a partition not held are not made, nor kept at the end that
/// is held.
#[test]
fn edges_added_together_to_a_partition_not_held_are_not_made() {
    let mut partitions: Partitions = Partitions::default();
    let [a, b] = [0, 0].map(|vgp| add(&mut partitions, vgp));
    let far = GlobalVertexId::new(Vgp::new(9), b.node());
    let follows = EdgeLabel::new(0);
    let link = |to| EdgeIntent::link(Ends::new(a, follows, to));
    let part: EdgeIntents = [far, b, far].map(link).into_iter().collect();
    let mut made = Vec::new();
    partitions.carry_out_edges(&part, |edge, _| made.push(*edge));
    assert_eq!(made, [link(b)]);
    let found = partitions.neighbors(a, follows, Direction::Outgoing);
    assert_eq!(found, Ok(vec![b]));
    assert_eq!(ghosts(&partitions, 0), 0);
}

#[test]
fn memories_are_equal_when_their_bytes_are() {
    let mut one = SharedMemory::default();
    let _: u64 = one.grow(1).unwrap();
    let mut other = SharedMemory::default();
    let _: u64 = other.grow(1).unwrap();
    one.write(5, &[7]);
    assert!(one != other, "one byte differs");
    other.write(5, &[7]);
    assert!(one == other, "the same bytes, in pages written apart");
}

#[test]
fn partitions_are_equal_when_they_hold_the_same_graphs() {
    let mut one: Partitions = Partitions::default();
    one.cover(Vec::new());
    one.hold(Vgp::new(0)).unwrap();
    let mut other: Partitions = Partitions::default();
    other.cover(Vec::new());
    other.hold(Vgp::new(1)).unwrap();
    assert!(one != other, "the same empty graph, in another partition");

    let mut more = one.clone();
    more.hold(Vgp::new(1)).unwrap();
    assert!(one != more, "one more partition");
    assert!(more != one, "one fewer partition");

    let mut grown = one.clone();
    let _: GlobalVertexId = add(&mut grown, 0);
    assert!(one != grown, "the same partition, one more vertex");
}
