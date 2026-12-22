//! What a change that fails leaves behind, and what makes two sets of
//! partitions the same.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::cell::Cell;

use lara_graph::EdgeLabel;
use lara_graph::memory::{GrowFailed, Memory};

use oleaph_graph::{
    Applied, Change, Ends, Error, GHOST, GlobalVertexId, Partitions, Place, SharedMemory, Vgp,
};

thread_local! {
    /// Whether a memory may grow, for every memory on this thread.
    static GROWS: Cell<bool> = const { Cell::new(true) };
}

/// A memory that stops growing when this thread says so.
#[derive(Debug, Default, PartialEq, Eq)]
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

fn add<M: Memory + Default>(partitions: &mut Partitions<M>, vgp: u16) -> GlobalVertexId {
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
    let _first = add(&mut partitions, 1);
    let place = Place::near([1, 2].map(Vgp::new), Vgp::new(1));
    let labels = Vec::new();
    let applied = partitions.apply(&Change::PlaceNode { place, labels });
    assert!(
        matches!(applied, Ok(Applied::Added(vertex)) if vertex.vgp() == Vgp::new(2)),
        "nothing is there yet: {applied:?}"
    );
}

fn ghosts<M: Memory>(partitions: &Partitions<M>, vgp: u16) -> usize {
    partitions
        .graph(Vgp::new(vgp))
        .map_or(0, |graph| graph.nodes_with_label(GHOST).count())
}

/// Edges from one vertex to many in another partition, until a memory is
/// full: the edge that fails leaves no ghost behind on either side.
#[test]
fn an_edge_that_fails_leaves_no_ghost() {
    for (from, to) in [(0, 1), (1, 0)] {
        GROWS.set(true);
        let mut partitions = Partitions::<Capped>::default();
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
    one.hold_new(Vgp::new(0)).unwrap();
    let mut other: Partitions = Partitions::default();
    other.hold_new(Vgp::new(1)).unwrap();
    assert!(one != other, "the same empty graph, in another partition");

    let mut more = one.clone();
    more.hold_new(Vgp::new(1)).unwrap();
    assert!(one != more, "one more partition");
    assert!(more != one, "one fewer partition");

    let mut grown = one.clone();
    let _: GlobalVertexId = add(&mut grown, 0);
    assert!(one != grown, "the same partition, one more vertex");
}
