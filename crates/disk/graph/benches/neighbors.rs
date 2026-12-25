//! What a hop from many vertices costs a shard: their neighbors along one
//! step, or their edges with what each carries, read one vertex at a time and
//! read together, on graphs too large for the processor's caches and on one
//! that fits.
//!
//! A quarter of the edges lead to other partitions, and each vertex has
//! edges of so many labels, in both directions.
#![expect(clippy::expect_used, reason = "a benchmark: a failure should stop it")]

use std::cell::LazyCell;
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_graph::{
    Change, EdgeValue, Ends, GlobalVertexId, GraphRead, Neighbors, Partitions, Vgp,
};
use {
    blake3 as _, oleaph_codec as _, proptest as _, serde_json as _, tempfile as _, thiserror as _,
};
#[cfg(feature = "replica")]
use {oleaph_crypto as _, oleaph_pages as _};

/// Vertices a hop goes on from: as many as one turn of a shard takes.
const FROM: u16 = 1024;

/// Edges that leave a vertex, over all labels.
const DEGREE: u32 = 12;

/// Numbers at random, the same from the same seed (splitmix64).
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let drawn = (z ^ (z >> 31)).checked_rem(u64::from(end)).unwrap_or(0);
        u32::try_from(drawn).unwrap_or(0)
    }

    fn vertex(&mut self, partitions: u16, each: u32) -> GlobalVertexId {
        let vgp = self.below(u32::from(partitions));
        let vgp = Vgp::new(u16::try_from(vgp).unwrap_or(0));
        GlobalVertexId::new(vgp, NodeId::new(self.below(each)))
    }
}

/// What a hop reads of a vertex's edges.
#[derive(Debug, Clone, Copy)]
enum Hop {
    /// Where they lead.
    Neighbors,
    /// That, and the eight bytes that each carries.
    Edges,
}

impl Hop {
    /// The change that adds an edge to read so.
    fn link(self, ends: Ends, dice: &mut Dice) -> Change {
        match self {
            Self::Neighbors => Change::AddEdge(ends),
            Self::Edges => {
                let value = EdgeValue::of(&u64::from(dice.below(u32::MAX)));
                let value = value.expect("a width that edges carry");
                Change::AddEdgeWithValue { ends, value }
            }
        }
    }

    const fn read(self, of: Neighbors) -> GraphRead {
        match self {
            Self::Neighbors => GraphRead::Neighbors(of),
            Self::Edges => GraphRead::Edges(of),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Neighbors => "hop",
            Self::Edges => "hop with values",
        }
    }
}

/// `partitions` partitions of `each` vertices, whose edges have one of
/// `kinds` labels.
fn graph((partitions, each, kinds): (u16, u32, u16), hop: Hop) -> Partitions {
    let mut graph = Partitions::default();
    let vertices = |node| (0..partitions).map(move |vgp| (Vgp::new(vgp), NodeId::new(node)));
    for (vgp, _) in (0..each).flat_map(vertices) {
        let labels = Vec::new();
        let _added = graph.apply(&Change::AddNode { vgp, labels });
    }
    let mut dice = Dice(1);
    let leaving = (0..DEGREE).flat_map(|_| (0..each).flat_map(vertices));
    for (vgp, node) in leaving {
        let far = dice.vertex(partitions, each);
        let is_far = dice.below(4) == 0;
        let to = GlobalVertexId::new(if is_far { far.vgp() } else { vgp }, far.node());
        let label = u16::try_from(dice.below(kinds.into())).unwrap_or(0);
        let ends = Ends::new(GlobalVertexId::new(vgp, node), EdgeLabel::new(label), to);
        let edge = hop.link(ends, &mut dice);
        let _linked = graph.apply(&edge).expect("room for an edge");
    }
    graph
}

fn hops(c: &mut Criterion) {
    for hop in [Hop::Neighbors, Hop::Edges] {
        measure(c, hop);
    }
}

fn measure(c: &mut Criterion, hop: Hop) {
    let mut group = c.benchmark_group(hop.name());
    let _: &mut _ = group.throughput(Throughput::Elements(FROM.into()));
    for (partitions, each, labels) in [
        (1, 200_000, 1),
        (1, 200_000, 4),
        (64, 3_000, 2),
        (1, 1_000, 2),
    ] {
        // Built only for the benchmarks that a filter leaves.
        let held = LazyCell::new(|| graph((partitions, each, labels), hop));
        let mut dice = Dice(2);
        // Vertices come in order, and other ones each time.
        let mut from = || -> Vec<GraphRead> {
            let mut from: Vec<_> = (0..FROM).map(|_| dice.vertex(partitions, each)).collect();
            from.sort_unstable();
            from.into_iter()
                .map(|vertex| Neighbors::new(vertex, EdgeLabel::new(0), Direction::Outgoing))
                .map(|of| hop.read(of))
                .collect()
        };
        let of = format!("{partitions} partitions of {each}, {labels} labels");
        let _: &mut _ = group.bench_function(BenchmarkId::new("one by one", &of), |b| {
            b.iter_batched_ref(
                &mut from,
                |reads| -> Vec<_> {
                    reads
                        .iter()
                        .map(|read| held.read(black_box(read)))
                        .collect()
                },
                criterion::BatchSize::SmallInput,
            );
        });
        let _: &mut _ = group.bench_function(BenchmarkId::new("together", &of), |b| {
            b.iter_batched_ref(
                &mut from,
                |reads| held.read_each(black_box(reads)),
                criterion::BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, hops);
criterion_main!(benches);
