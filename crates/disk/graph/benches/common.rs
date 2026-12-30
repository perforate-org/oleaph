//! What it costs a shard to tell what two vertices share, of one partition
//! and of two, where they have about as many edges and where one has many
//! more: listed and compared, and as [`Partitions::common`] does it.
//!
//! The edges lead to vertices of any partition, each with eight bytes.
#![expect(clippy::expect_used, reason = "a benchmark: a failure should stop it")]

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_graph::{
    Ask as _, Change, Common, EdgeValue, Ends, Finding, GlobalVertexId, Neighbors, Partitions,
    Step, Vgp,
};
use {
    blake3 as _, oleaph_codec as _, proptest as _, serde_json as _, tempfile as _, thiserror as _,
};
#[cfg(feature = "replica")]
use {oleaph_crypto as _, oleaph_pages as _};

/// The vertices of each graph, over all of its partitions.
const VERTICES: u32 = 16_384;

const LABEL: EdgeLabel = EdgeLabel::new(0);

/// The `at`th vertex of a graph of so many partitions.
fn vertex(at: u32, partitions: u32) -> GlobalVertexId {
    let vgp = at.checked_rem(partitions).unwrap_or(0);
    let vgp = Vgp::new(u16::try_from(vgp).unwrap_or(0));
    let node = at.checked_div(partitions).unwrap_or(0);
    GlobalVertexId::new(vgp, NodeId::new(node))
}

/// A graph of `partitions` partitions whose first two vertices have
/// `degrees` edges.
fn graph(partitions: u32, degrees: [u32; 2]) -> Partitions {
    let mut graph = Partitions::default();
    for at in 0..VERTICES {
        let vgp = vertex(at, partitions).vgp();
        let labels = Vec::new();
        let _added = graph.apply(&Change::AddNode { vgp, labels });
    }
    let mut drawn = 1_u32;
    for (from, degree) in (0..).zip(degrees) {
        for _ in 0..degree {
            // Numbers at random, the same each time (Numerical Recipes).
            drawn = drawn.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let to = vertex(drawn >> 18, partitions);
            let ends = Ends::new(vertex(from, partitions), LABEL, to);
            let value = EdgeValue::of(&u64::from(drawn)).expect("a width that edges carry");
            let edge = Change::AddEdgeWithValue { ends, value };
            let _linked = graph.apply(&edge).expect("room for an edge");
        }
    }
    graph
}

/// What `common` finds in `graph`, of all that both vertices lead to.
fn listed(graph: &Partitions, common: &Common) -> Vec<GlobalVertexId> {
    let found = graph.read_each(&common.reads().map(Neighbors::read));
    let vertices = |finding: Finding| Neighbors::found(finding.expect("a vertex"));
    let mut found = found.into_iter().map(vertices);
    let mut next = || found.next().flatten().expect("its neighbors");
    Common::among(next(), next())
}

fn common(c: &mut Criterion) {
    for partitions in [1, 1024] {
        for degrees in [
            [16, 16],
            [256, 256],
            [4096, 4096],
            [16, 256],
            [16, 4096],
            [256, 4096],
        ] {
            measure(c, partitions, degrees);
        }
    }
}

fn measure(c: &mut Criterion, partitions: u32, degrees: [u32; 2]) {
    let mut group = c.benchmark_group("common");
    let graph = graph(partitions, degrees);
    let ends = [0, 1].map(|at| vertex(at, partitions));
    let common = Common::new(ends, Step::new(LABEL, Direction::Outgoing));
    let of = format!("{partitions} partitions, {degrees:?} edges");
    let _: &mut _ = group.bench_function(BenchmarkId::new("listed", &of), |b| {
        b.iter(|| listed(&graph, &black_box(common)));
    });
    let _: &mut _ = group.bench_function(BenchmarkId::new("shared", &of), |b| {
        b.iter(|| graph.common(&black_box(common)));
    });
    group.finish();
}

criterion_group!(benches, common);
criterion_main!(benches);
