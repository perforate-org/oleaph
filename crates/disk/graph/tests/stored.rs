//! The graph kept in its page space comes back as it was checkpointed.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::path::Path;

use lara_graph::EdgeLabel;
use oleaph_graph::{
    Applied, Change, Ends, GlobalVertexId, Partitions, Stored, Tract, Vgp, Writing,
};

const FOLLOWS: EdgeLabel = EdgeLabel::new(0);

fn add(partitions: &mut Partitions, vgp: u32) -> GlobalVertexId {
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

/// Partition `vgp`, in a graph of its own.
const fn alone(vgp: u32) -> Tract {
    Tract::of(Vgp::new(vgp))
}

fn link(partitions: &mut Partitions, from: GlobalVertexId, to: GlobalVertexId) {
    let _: Applied = partitions
        .apply(&Change::AddEdge(Ends::new(from, FOLLOWS, to)))
        .unwrap();
}

/// Checkpoints `partitions` into `stored`, staged, and hands back its seq.
fn checkpoint(stored: &mut Stored, partitions: &Partitions) -> u64 {
    let written = stored.freeze(partitions).unwrap().unwrap().write().unwrap();
    stored.stage(written).unwrap();
    stored.seq()
}

fn reopened(dir: &Path, seq: u64) -> Partitions {
    Stored::open_at(dir, seq).unwrap().read().unwrap()
}

#[test]
fn a_graph_comes_back_as_each_checkpoint_left_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut stored = Stored::open(dir.path()).unwrap();
    assert!(
        stored.read().unwrap() == Partitions::default(),
        "a new space holds nothing"
    );
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let hub = add(&mut partitions, 4);
    for i in 0..3_000_u16 {
        let other = add(&mut partitions, [4, 5][usize::from(i % 2)]);
        link(&mut partitions, hub, other);
    }
    let first = checkpoint(&mut stored, &partitions);
    stored.settle().unwrap();
    let before = partitions.clone();
    let late = add(&mut partitions, 5);
    link(&mut partitions, hub, late);
    let second = checkpoint(&mut stored, &partitions);
    drop(stored);
    assert!(
        reopened(dir.path(), first) == before,
        "the staged checkpoint taken back"
    );
    assert!(
        Stored::open_at(dir.path(), second).is_err(),
        "taken back for good"
    );

    let mut again = Stored::open(dir.path()).unwrap();
    assert!(
        again.read().unwrap() == before,
        "opened at the newest checkpoint"
    );
    let third = checkpoint(&mut again, &partitions);
    again.settle().unwrap();
    drop(again);
    assert!(reopened(dir.path(), third) == partitions, "settled");
}

#[test]
fn the_regions_of_a_partition_let_go_hold_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut stored = Stored::open(dir.path()).unwrap();
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let (a, b) = (add(&mut partitions, 1), add(&mut partitions, 2));
    link(&mut partitions, a, b);
    let first = checkpoint(&mut stored, &partitions);
    assert_eq!(first, 1, "the first checkpoint");
    stored.settle().unwrap();
    let moved = partitions.split_off(Vgp::new(2)).unwrap();
    assert_eq!(moved.held().count(), 1);
    let c = add(&mut partitions, 3);
    link(&mut partitions, a, c);
    let seq = checkpoint(&mut stored, &partitions);
    stored.settle().unwrap();
    drop(stored);
    let back = reopened(dir.path(), seq);
    assert!(back == partitions, "partition 3 where partition 2 was");
    assert_eq!(back.held().collect::<Vec<_>>(), [1, 3].map(alone));
}

#[test]
fn a_reopened_space_hands_out_only_regions_no_one_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut stored = Stored::open(dir.path()).unwrap();
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let (a, b) = (add(&mut partitions, 1), add(&mut partitions, 2));
    link(&mut partitions, a, b);
    let first = checkpoint(&mut stored, &partitions);
    assert_eq!(first, 1, "the first checkpoint");
    stored.settle().unwrap();
    let moved = partitions.split_off(Vgp::new(2)).unwrap();
    assert_eq!(moved.held().count(), 1);
    let seq = checkpoint(&mut stored, &partitions);
    stored.settle().unwrap();
    drop(stored);

    let mut again = Stored::open_at(dir.path(), seq).unwrap();
    assert!(again.read().unwrap() == partitions, "partition 1 alone");
    let c = add(&mut partitions, 3);
    link(&mut partitions, a, c);
    let last = checkpoint(&mut again, &partitions);
    again.settle().unwrap();
    drop(again);
    assert!(
        reopened(dir.path(), last) == partitions,
        "partition 3 beside partition 1, not over it"
    );
}

#[test]
fn a_partition_on_its_way_in_comes_back_and_lands_after_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut giver = Partitions::default();
    giver.cover(Vec::new());
    let (a, b) = (add(&mut giver, 1), add(&mut giver, 2));
    link(&mut giver, a, b);
    let mut taker = Partitions::default();
    taker.cover(Vec::new());
    let _own = add(&mut taker, 7);
    let (chunk, _) = giver.chunk_after(None).unwrap();
    assert_eq!(taker.stage(&chunk), Ok(alone(1)));

    let mut stored = Stored::open(dir.path()).unwrap();
    let first = checkpoint(&mut stored, &taker);
    stored.settle().unwrap();
    let back = reopened(dir.path(), first);
    assert!(back == taker, "still on its way in");
    assert_eq!(back.held().collect::<Vec<_>>(), [alone(7)]);

    taker.land();
    let second = checkpoint(&mut stored, &taker);
    stored.settle().unwrap();
    let landed = reopened(dir.path(), second);
    assert!(landed == taker, "held");
    assert_eq!(landed.held().collect::<Vec<_>>(), [1, 7].map(alone));
}

#[test]
fn a_side_of_a_cut_goes_on_from_where_its_checkpoint_was() {
    let dir = tempfile::tempdir().unwrap();
    let mut stored = Stored::open(dir.path()).unwrap();
    let _none = stored.read().unwrap();
    let mut partitions = Partitions::default();
    let hub = add(&mut partitions, 4);
    for at in 0..3_000_u32 {
        let other = add(&mut partitions, 4 + at % 2);
        link(&mut partitions, hub, other);
    }
    let _whole = checkpoint(&mut stored, &partitions);
    stored.settle().unwrap();

    let at = Vgp::new(5);
    partitions.cut(at).unwrap();
    let sides: Vec<Tract> = partitions.held().collect();
    assert_eq!(sides.len(), 2);
    // The hub, which has more edges than are copied with it, and some.
    for side in &sides {
        assert_eq!(partitions.write(side.first(), 4_000).unwrap(), Writing::On);
    }
    let _half = checkpoint(&mut stored, &partitions);
    stored.settle().unwrap();
    drop(stored);

    let mut again = Stored::open(dir.path()).unwrap();
    let mut back = again.read().unwrap();
    assert!(back == partitions, "as it was half written");
    assert!(back.writing().eq(sides.iter().copied()));
    for side in &sides {
        for graph in [&mut back, &mut partitions] {
            assert_eq!(graph.write(side.first(), u32::MAX).unwrap(), Writing::Done);
        }
    }
    assert!(back == partitions, "and once it is whole");
    let _done = checkpoint(&mut again, &back);
    again.settle().unwrap();
    drop(again);
    let mut last = Stored::open(dir.path()).unwrap();
    assert!(last.read().unwrap() == partitions, "which is all there is");
}
