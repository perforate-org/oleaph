//! Graphs most of whose pages are in a file read and change as those that are
//! in memory whole.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::sync::Arc;

use lara_graph::{Direction, EdgeLabel};
use oleaph_graph::{
    Applied, Change, Checkpointed, Ends, GlobalVertexId, PAGE, Partitions, Roots, Stored, Swap,
    Tract, Vgp,
};
use proptest::prelude::*;

use {
    blake3 as _, bytes as _, crc32c as _, criterion as _, leb128fmt as _, oleaph_codec as _,
    oleaph_cow as _, oleaph_crypto as _, oleaph_pages as _, oleaph_wal as _, parking_lot as _,
    serde_json as _, thiserror as _,
};

const FOLLOWS: EdgeLabel = EdgeLabel::new(1);

/// How many vertices there are.
const VERTICES: u32 = 2_000;

/// What is done next.
#[derive(Debug, Clone)]
enum Step {
    /// Adds an edge between the vertices of these places.
    Link(u32, u32),
    Unlink(u32, u32),
    Read(u32),
    /// Lets go of all but so many pages.
    Shed(u64),
    /// Cuts the graph at a partition, and writes some of the halves afresh.
    Cut(u32),
    Write(u32),
    /// Sets the graph aside to be checkpointed, if no other is.
    Freeze,
    /// Makes what was set aside the newest checkpoint, and has the graph and
    /// that find their pages there.
    Stage,
}

fn step() -> impl Strategy<Value = Step> {
    let vertex = || 0..VERTICES;
    prop_oneof![
        6 => (vertex(), vertex()).prop_map(|(from, to)| Step::Link(from, to)),
        1 => (vertex(), vertex()).prop_map(|(from, to)| Step::Unlink(from, to)),
        4 => vertex().prop_map(Step::Read),
        4 => (0_u64..20).prop_map(Step::Shed),
        1 => (1_u32..4).prop_map(Step::Cut),
        1 => (1_u32..3_000).prop_map(Step::Write),
        2 => Just(Step::Freeze),
        2 => Just(Step::Stage),
    ]
}

/// A graph of four partitions with some edges, and its vertices.
fn graph() -> (Partitions, Vec<GlobalVertexId>) {
    let mut graph: Partitions = Partitions::default();
    let vertices: Vec<_> = (0..VERTICES)
        .map(|at| {
            let (vgp, labels) = (Vgp::new(at % 4), Vec::new());
            match graph.apply(&Change::AddNode { vgp, labels }) {
                Ok(Applied::Added(vertex)) => vertex,
                other => panic!("{other:?}"),
            }
        })
        .collect();
    for (at, from) in vertices.iter().enumerate() {
        let to = vertices.iter().cycle().nth(at.saturating_mul(7)).unwrap();
        let _linked = graph
            .apply(&Change::AddEdge(Ends::new(*from, FOLLOWS, *to)))
            .unwrap();
    }
    (graph, vertices)
}

/// Has `graph` be found in the files of `checkpoint`, three pages at a time:
/// in how many steps.
fn rest_in_steps(checkpoint: &mut Checkpointed, graph: &mut Partitions) -> u64 {
    let mut steps = 1;
    while checkpoint.rest_some(graph, 3).unwrap().is_continue() {
        steps += 1;
        assert!(steps < 100_000, "it never ends");
    }
    steps
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn a_graph_in_a_file_is_as_one_in_memory(steps in proptest::collection::vec(step(), 1..80)) {
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(Swap::new(dir.path()).unwrap());
        let (mut kept, vertices) = graph();
        let mut paged = kept.clone();
        let mut roots = Roots::of(&paged);
        let files = tempfile::tempdir().unwrap();
        let mut stored = Stored::open(files.path()).unwrap();
        let mut frozen = None;
        let mut newest = (Partitions::default(), Partitions::default());
        let vertex = |at: u32| vertices[usize::try_from(at).unwrap()];
        for step in steps {
            match step {
                Step::Link(from, to) => {
                    let link = Change::AddEdge(Ends::new(vertex(from), FOLLOWS, vertex(to)));
                    prop_assert_eq!(paged.apply(&link), kept.apply(&link));
                }
                Step::Unlink(from, to) => {
                    let link = Change::RemoveEdge(Ends::new(vertex(from), FOLLOWS, vertex(to)));
                    prop_assert_eq!(paged.apply(&link), kept.apply(&link));
                }
                Step::Read(at) => {
                    let read = |of: &Partitions| of.neighbors(vertex(at), FOLLOWS, Direction::Outgoing);
                    prop_assert_eq!(read(&paged), read(&kept));
                }
                Step::Shed(pages) => {
                    let room = pages * u64::try_from(PAGE).unwrap();
                    // What was looked at stays the first time it is come by.
                    for _ in 0..3 {
                        let before = paged.resident();
                        let shed = paged.shed(&swap, room, usize::MAX).unwrap();
                        // A few are looked at as the graph is opened again.
                        let after = paged.resident();
                        prop_assert!(after <= before && after >= before - shed);
                    }
                }
                Step::Cut(at) => {
                    prop_assert_eq!(paged.cut(Vgp::new(at)), kept.cut(Vgp::new(at)));
                }
                Step::Write(most) => {
                    let writing: Vec<_> = kept.writing().map(Tract::first).collect();
                    for vgp in writing {
                        prop_assert_eq!(paged.write(vgp, most), kept.write(vgp, most));
                    }
                }
                Step::Freeze => {
                    let freezing = stored.freeze(&paged);
                    prop_assert_eq!(freezing.is_some(), frozen.is_none());
                    if let Some(freezing) = freezing {
                        frozen = Some((freezing, paged.clone(), kept.clone()));
                    }
                }
                Step::Stage => {
                    if let Some((freezing, mut image, then)) = frozen.take() {
                        stored.stage(freezing.write().unwrap()).unwrap();
                        stored.settle().unwrap();
                        stored.resting().rest_alone(&mut image).unwrap();
                        prop_assert!(newest.0 == newest.1, "the last one is as it was");
                        newest = (image, then);
                    }
                    if let Some(merging) = stored.merging() {
                        stored.install_merge(merging.write().unwrap()).unwrap();
                    }
                    // A few pages at a time, while the graph goes on.
                    let mut resting = stored.resting();
                    let _steps = rest_in_steps(&mut resting, &mut paged);
                }
            }
        }
        roots.update(&paged, (0..4).map(Vgp::new));
        prop_assert_eq!(roots.root(), Roots::of(&kept).root(), "the pages that changed are known");
        prop_assert!(paged == kept);
        prop_assert!(newest.0 == newest.1);
    }
}

#[test]
fn a_graph_takes_no_more_memory_than_it_has_room_for() {
    let dir = tempfile::tempdir().unwrap();
    let swap = Arc::new(Swap::new(dir.path()).unwrap());
    let (mut graph, vertices) = graph();
    let whole = graph.resident();
    assert!(whole > 0, "it takes some to begin with");
    let room = whole.div_ceil(4);
    let page = u64::try_from(PAGE).unwrap();
    assert_eq!(
        graph.shed(&swap, whole, usize::MAX).unwrap(),
        0,
        "all has room"
    );
    let mut turns = 0;
    while graph.resident() > room {
        assert!(graph.shed(&swap, room, 3).unwrap() <= 3 * page);
        turns += 1;
        assert!(turns < 10_000, "it never gets there");
    }
    assert!(graph.resident() + page > room, "no more than it has to");
    let one = vertices.first().unwrap();
    assert_eq!(graph.degree(*one, FOLLOWS, Direction::Outgoing), Ok(1));
}

#[test]
fn a_graph_stays_in_memory_while_no_checkpoint_is_known_to_have_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut stored = Stored::open(dir.path()).unwrap();
    let (mut graph, vertices) = graph();
    let whole = graph.resident();
    let freezing = stored.freeze(&graph).unwrap();
    stored.resting().rest_alone(&mut graph).unwrap();
    assert_eq!(graph.resident(), whole, "no file has it yet");
    let ends = Ends::new(vertices[0], FOLLOWS, vertices[1]);
    let _linked = graph.apply(&Change::AddEdge(ends)).unwrap();
    let kept = graph.clone();
    assert!(stored.freeze(&graph).is_none(), "another is on its way");
    stored.stage(freezing.write().unwrap()).unwrap();
    stored.settle().unwrap();
    stored.resting().rest_alone(&mut graph).unwrap();
    let changed = graph.resident();
    assert!(changed > 0 && changed < whole, "but what was not written");
    assert!(graph == kept, "as it went on");
}

#[test]
fn a_graph_takes_no_memory_for_what_its_checkpoint_has() {
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let [swapped, files] = &dirs;
    let swap = Arc::new(Swap::new(swapped.path()).unwrap());
    let mut stored = Stored::open(files.path()).unwrap();
    let (mut graph, _) = graph();
    let whole = graph.resident();
    let freezing = stored.freeze(&graph).unwrap();
    let mut image = graph.clone();
    stored.stage(freezing.write().unwrap()).unwrap();
    stored.settle().unwrap();
    let mut resting = stored.resting();
    let steps = rest_in_steps(&mut resting, &mut graph);
    let page = u64::try_from(PAGE).unwrap();
    assert!(steps * 3 * page >= whole, "a few pages at a time");
    assert_eq!(graph.resident(), whole, "it stays in memory too");
    stored.resting().rest_alone(&mut image).unwrap();
    let opened = image.resident();
    assert!(opened * 4 <= whole, "no more than it opens with");
    for _ in 0..2 {
        let _shed = graph.shed(&swap, 0, usize::MAX).unwrap();
    }
    assert_eq!(graph.resident(), opened, "and so does the graph");
    assert_eq!(image, graph);
}

#[test]
fn a_graph_in_a_file_is_cut_in_chunks_from_there() {
    let dir = tempfile::tempdir().unwrap();
    let swap = Arc::new(Swap::new(dir.path()).unwrap());
    let (mut graph, _) = graph();
    let chunks = |of: &Partitions| {
        let first = of.chunk_after(None);
        let next = |(_, mark): &(Vec<u8>, _)| of.chunk_after(Some(*mark));
        let all = std::iter::successors(first, next);
        all.map(|(chunk, _)| chunk).collect::<Vec<_>>()
    };
    let kept = chunks(&graph);
    for _ in 0..2 {
        let _shed = graph.shed(&swap, 0, usize::MAX).unwrap();
    }
    let before = graph.resident();
    assert!(chunks(&graph) == kept, "the same");
    assert_eq!(graph.resident(), before, "none came back for it");
}
