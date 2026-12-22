//! A graph read as it was, against the graph itself at each version: the
//! changes a read does not see are undone, whichever they are.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, Ends, Failure, GlobalVertexId, Neighboring, Neighbors, Partitions, Past,
    Refusal, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const LABEL: EdgeLabel = EdgeLabel::new(0);

/// A graph and its past, each change a version.
struct Shard {
    graph: Partitions,
    past: Past,
    version: u64,
}

impl Shard {
    fn new() -> Self {
        Self {
            graph: Partitions::default(),
            past: Past::since(0),
            version: 0,
        }
    }

    fn apply(&mut self, change: &Change) -> Applied {
        self.version = self.version.checked_add(1).unwrap();
        let applied = self.graph.apply(change).unwrap();
        self.past.note(self.version, change, applied);
        applied
    }

    fn vertex(&mut self, vgp: u16) -> GlobalVertexId {
        let added = self.apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        });
        let Applied::Added(vertex) = added else {
            panic!("{added:?}");
        };
        vertex
    }

    fn at(&self, version: u64, neighbors: &Neighbors) -> Neighboring {
        sorted(
            self.past
                .neighbors(&self.graph, neighbors, |made| made <= version),
        )
    }
}

fn sorted(found: Neighboring) -> Neighboring {
    found.map(|mut vertices| {
        vertices.sort_unstable();
        vertices
    })
}

const fn out(vertex: GlobalVertexId) -> Neighbors {
    Neighbors::new(vertex, LABEL, Direction::Outgoing)
}

#[test]
fn a_change_seen_after_one_not_seen_is_read_alone() {
    let mut shard = Shard::new();
    let [a, b, c] = [1, 1, 2].map(|vgp| shard.vertex(vgp));
    let _b = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, b)));
    let _c = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, c)));
    let read = |sees: &dyn Fn(u64) -> bool| shard.past.neighbors(&shard.graph, &out(a), sees);
    assert_eq!(read(&|made| made != 4), Ok(vec![c]), "the later one");
    assert_eq!(read(&|made| made != 5), Ok(vec![b]), "the earlier one");
    assert_eq!(read(&|made| made < 4), Ok(vec![]), "neither");
}

#[test]
fn a_vertex_not_added_yet_is_missing() {
    let mut shard = Shard::new();
    let a = shard.vertex(1);
    let missing = Refusal::Failed {
        vgp: Vgp::new(1),
        failure: Failure::Missing,
    };
    assert_eq!(shard.at(0, &out(a)), Err(missing), "before");
    assert_eq!(shard.at(1, &out(a)), Ok(vec![]), "since");
}

#[test]
fn what_is_forgotten_is_not_reached() {
    let mut shard = Shard::new();
    let [a, b] = [1, 1].map(|vgp| shard.vertex(vgp));
    for _ in 0..3 {
        let _added = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, b)));
    }
    shard.past.forget(4);
    assert!(!shard.past.reaches(3), "behind the horizon");
    assert!(shard.past.reaches(4), "at it");
    assert_eq!(shard.at(4, &out(a)), Ok(vec![b, b]));
    shard.past.forget(2);
    assert!(!shard.past.reaches(3), "the horizon does not go back");
    assert_eq!(shard.at(5, &out(a)), Ok(vec![b, b, b]), "the newest");
}

#[test]
fn each_half_of_a_split_shard_forgets_its_own_changes() {
    let mut left = Shard::new();
    let first = Vgp::new(2);
    let ends = [1, 2].map(|vgp| [vgp, vgp].map(|vgp| left.vertex(vgp)));
    for [from, to] in ends {
        let _added = left.apply(&Change::AddEdge(Ends::new(from, LABEL, to)));
    }
    let right = Shard {
        graph: left.graph.split_off(first),
        past: left.past.split_off(first),
        version: left.version,
    };
    for (mut half, [from, to]) in [left, right].into_iter().zip(ends) {
        let unseen = |shard: &Shard| {
            shard
                .past
                .neighbors(&shard.graph, &out(from), |made| made < 5)
        };
        assert_eq!(unseen(&half), Ok(vec![]), "it can still undo the edge");
        half.past.forget(half.version);
        // Not a read it reaches, but one that shows what it kept.
        assert_eq!(unseen(&half), Ok(vec![to]), "it keeps nothing to undo");
    }
}

#[derive(Debug, Clone)]
enum Op {
    Vertex(u16),
    Add(usize, u16, usize),
    Remove(usize, u16, usize),
}

fn op() -> impl Strategy<Value = Op> {
    let ends = || (any::<usize>(), 0_u16..2, any::<usize>());
    prop_oneof![
        2 => (0_u16..3).prop_map(Op::Vertex),
        4 => ends().prop_map(|(from, label, to)| Op::Add(from, label, to)),
        3 => ends().prop_map(|(from, label, to)| Op::Remove(from, label, to)),
    ]
}

fn pick(vertices: &[GlobalVertexId], index: usize) -> Option<GlobalVertexId> {
    vertices.get(index.checked_rem(vertices.len())?).copied()
}

/// Every read of every vertex.
fn reads(vertices: &[GlobalVertexId]) -> impl Iterator<Item = Neighbors> + '_ {
    vertices.iter().flat_map(|&vertex| {
        [0, 1].into_iter().flat_map(move |label| {
            [Direction::Outgoing, Direction::Incoming]
                .map(|direction| Neighbors::new(vertex, EdgeLabel::new(label), direction))
        })
    })
}

proptest! {
    #[test]
    fn the_past_reads_as_the_graph_did(
        ops in proptest::collection::vec(op(), 1..40),
        forgotten in 0_u64..10,
        at in 0_u16..4,
    ) {
        let mut shard = Shard::new();
        let mut vertices = Vec::new();
        let mut was = Vec::new();
        for op in ops {
            match op {
                Op::Vertex(vgp) => vertices.push(shard.vertex(vgp)),
                Op::Add(leaves, label, enters) | Op::Remove(leaves, label, enters) => {
                    let picked = pick(&vertices, leaves).zip(pick(&vertices, enters));
                    let Some((from, to)) = picked else { continue };
                    let ends = Ends::new(from, EdgeLabel::new(label), to);
                    let _applied = shard.apply(&if matches!(op, Op::Add(..)) {
                        Change::AddEdge(ends)
                    } else {
                        Change::RemoveEdge(ends)
                    });
                }
            }
            let found: Vec<_> = reads(&vertices)
                .map(|read| (read, sorted(read.read(&shard.graph))))
                .collect();
            was.push((shard.version, found));
        }
        shard.past.forget(forgotten);
        let first = Vgp::new(at);
        let right = Shard {
            graph: shard.graph.split_off(first),
            past: shard.past.split_off(first),
            version: shard.version,
        };
        prop_assert!(shard.past.reaches(forgotten) && right.past.reaches(forgotten));
        for (version, found) in was.into_iter().filter(|(version, _)| *version >= forgotten) {
            for (read, expected) in found {
                let half = if read.vgp() < first { &shard } else { &right };
                prop_assert_eq!(half.at(version, &read), expected, "{:?} at {}", read, version);
            }
        }
    }
}
