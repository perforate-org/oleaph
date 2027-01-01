//! What two vertices share, against what each of them leads to.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeSet;

use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, Common, EdgeValue, Ends, Failure, GlobalVertexId, Made, Partitions, Past,
    Refusal, Step, Vgp,
};
use oleaph_pages as _;
use proptest::collection::vec;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const PLAIN: EdgeLabel = EdgeLabel::new(0);
const VALUED: EdgeLabel = EdgeLabel::new(1);
const OUT: Direction = Direction::Outgoing;

/// A graph and its past, each change a version.
struct Shard {
    graph: Partitions,
    past: Past,
    version: u64,
    vertices: Vec<GlobalVertexId>,
}

impl Shard {
    /// `count` vertices, one after another in each of `partitions`.
    fn new(count: u16, partitions: u16) -> Self {
        let mut shard = Self {
            graph: Partitions::default(),
            past: Past::since(0),
            version: 0,
            vertices: Vec::new(),
        };
        for at in 0..count {
            let vgp = Vgp::new(u32::from(at % partitions));
            let labels = Vec::new();
            let added = shard.apply(&Change::AddNode { vgp, labels });
            let Applied::Added(vertex) = added else {
                panic!("{added:?}");
            };
            shard.vertices.push(vertex);
        }
        shard
    }

    fn apply(&mut self, change: &Change) -> Applied {
        self.version += 1;
        let effect = self.graph.make(change).unwrap();
        self.past.note(self.version, Made::change(change, &effect));
        effect.applied()
    }

    fn ends(&self, (from, label, to): (usize, EdgeLabel, usize)) -> Ends {
        Ends::new(self.vertices[from], label, self.vertices[to])
    }

    /// Adds an edge, which carries a value if it is [`VALUED`].
    fn link(&mut self, edge: (usize, EdgeLabel, usize)) {
        let ends = self.ends(edge);
        let _linked = self.apply(&if edge.1 == VALUED {
            let value = EdgeValue::of(&self.version).unwrap();
            Change::AddEdgeWithValue { ends, value }
        } else {
            Change::AddEdge(ends)
        });
    }

    /// What the vertices at `of` shared as of `version`.
    fn common(
        &self,
        version: u64,
        of: [GlobalVertexId; 2],
        step: Step,
    ) -> Result<Vec<GlobalVertexId>, Refusal> {
        let sees = |made| made <= version;
        self.past
            .common(&self.graph, &Common::new(of, step), &(version, sees))
    }
}

/// What both of the vertices at `of` have edges of `label` to in
/// `direction`, of `edges`.
fn shared(
    shard: &Shard,
    edges: &[(usize, EdgeLabel, usize)],
    of: [usize; 2],
    (label, direction): (EdgeLabel, Direction),
) -> Vec<GlobalVertexId> {
    let [one, other] = of.map(|at| -> BTreeSet<_> {
        let edges = edges.iter().filter(|(_, kind, _)| *kind == label);
        let far = edges.filter_map(|(from, _, to)| match direction {
            Direction::Incoming => (*to == at).then_some(*from),
            Direction::Outgoing | Direction::Undirected => (*from == at).then_some(*to),
        });
        far.map(|far| shard.vertices[far]).collect()
    });
    one.intersection(&other).copied().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Vertices of one partition or of several share what both lead to, now
    /// and at every version before, whatever was added since.
    #[test]
    fn two_vertices_share_what_both_lead_to(
        partitions in 1..4_u16,
        // Most edges have an end among the first few vertices.
        edges in vec((0..4_usize, prop::bool::ANY, 0..24_usize, prop::bool::ANY), 1..120),
    ) {
        let mut shard = Shard::new(24, partitions);
        let from = shard.version;
        let edges: Vec<_> = { edges }
            .into_iter()
            .map(|(hub, is_valued, far, is_back)| {
                let label = if is_valued { VALUED } else { PLAIN };
                if is_back { (far, label, hub) } else { (hub, label, far) }
            })
            .collect();
        for edge in &edges {
            shard.link(*edge);
        }
        let pairs = (0..4).flat_map(|one| (0..5).map(move |other| [one, other]));
        for (of, added) in pairs.zip([edges.len(), edges.len().div_ceil(2), 0].into_iter().cycle()) {
            for label in [PLAIN, VALUED] {
                for direction in [OUT, Direction::Incoming] {
                    let version = from + u64::try_from(added).unwrap();
                    let vertices = of.map(|at| shard.vertices[at]);
                    let step = Step::new(label, direction);
                    prop_assert_eq!(
                        shard.common(version, vertices, step),
                        Ok(shared(&shard, &edges[..added], of, (label, direction))),
                        "{:?} at {}", of, version
                    );
                }
            }
        }
    }
}

#[test]
fn a_vertex_shares_its_few_edges_with_one_that_has_many() {
    for (partitions, label) in [(1, PLAIN), (1, VALUED), (2, PLAIN), (2, VALUED)] {
        let mut shard = Shard::new(80, partitions);
        for to in 2..70 {
            shard.link((0, label, to));
        }
        // Two to a vertex that the other leads to as well, and one to one
        // that it does not lead to, though its partition knows of it.
        for to in [9, 8, 9, 75] {
            shard.link((1, label, to));
        }
        shard.link((0, EdgeLabel::new(2), 75));
        let step = Step::new(label, OUT);
        let mut both = [8, 9].map(|at| shard.vertices[at]);
        both.sort_unstable();
        for of in [[0, 1], [1, 0]] {
            let of = of.map(|at| shard.vertices[at]);
            let found = shard.common(shard.version, of, step);
            assert_eq!(found, Ok(both.to_vec()), "{partitions} partitions");
        }
    }
}

#[test]
fn a_removed_edge_was_shared_before() {
    for partitions in [1, 3] {
        let mut shard = Shard::new(3, partitions);
        shard.link((0, PLAIN, 2));
        shard.link((1, PLAIN, 2));
        let before = shard.version;
        let ends = shard.ends((1, PLAIN, 2));
        let _gone = shard.apply(&Change::RemoveEdge(ends));
        let (of, step) = ([0, 1].map(|at| shard.vertices[at]), Step::new(PLAIN, OUT));
        assert_eq!(shard.common(before, of, step), Ok(vec![shard.vertices[2]]));
        assert_eq!(shard.common(shard.version, of, step), Ok(vec![]));
    }
}

#[test]
fn a_vertex_that_is_not_there_shares_nothing() {
    let mut shard = Shard::new(3, 2);
    // A ghost of the second vertex in the partition of the first.
    shard.link((0, PLAIN, 1));
    let step = Step::new(PLAIN, OUT);
    let [first, second, third] = [0, 1, 2].map(|at| shard.vertices[at]);
    let ghost = GlobalVertexId::new(first.vgp(), NodeId::new(2));
    let missing = GlobalVertexId::new(first.vgp(), NodeId::new(9));
    let unheld = GlobalVertexId::new(Vgp::new(7), NodeId::new(0));
    for here in [first, second, third] {
        for gone in [ghost, missing, unheld] {
            for of in [[here, gone], [gone, here]] {
                let found = shard.common(shard.version, of, step);
                assert!(found.is_err(), "{of:?}: {found:?}");
            }
        }
    }
    let late = shard.common(2, [first, third], step);
    let failure = Failure::Missing;
    let vgp = third.vgp();
    assert_eq!(late, Err(Refusal::Failed { vgp, failure }), "not added yet");
}
