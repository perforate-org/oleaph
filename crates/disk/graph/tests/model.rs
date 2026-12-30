//! The partitions against a model: a list of vertices and a multiset of
//! edges. Whatever changes apply, each vertex's neighbors are the model's,
//! however the edges are split across partitions, and stay so when every
//! partition is let go and taken back.
#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_graph::{
    Applied, Change, EdgeValue, Ends, Error, GHOST, GlobalVertexId, GraphRead, Neighbors,
    Partitions, Removed, Vgp,
};
use proptest::prelude::*;

const PARTITIONS: u32 = 3;
const LABELS: u16 = 2;

#[derive(Debug, Clone)]
enum Op {
    AddNode { vgp: u32 },
    AddEdge { from: usize, label: u16, to: usize },
    RemoveEdge { from: usize, label: u16, to: usize },
    Reopen,
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        2 => (0..PARTITIONS).prop_map(|vgp| Op::AddNode { vgp }),
        4 => (any::<usize>(), 0..LABELS, any::<usize>())
            .prop_map(|(from, label, to)| Op::AddEdge { from, label, to }),
        3 => (any::<usize>(), 0..LABELS, any::<usize>())
            .prop_map(|(from, label, to)| Op::RemoveEdge { from, label, to }),
        1 => Just(Op::Reopen),
    ];
    proptest::collection::vec(op, 1..120)
}

#[derive(Default)]
struct Model {
    vertices: Vec<GlobalVertexId>,
    edges: Vec<(GlobalVertexId, u16, GlobalVertexId)>,
}

impl Model {
    fn pick(&self, i: usize) -> Option<GlobalVertexId> {
        self.vertices
            .get(i.checked_rem(self.vertices.len())?)
            .copied()
    }

    fn neighbors(
        &self,
        v: GlobalVertexId,
        label: u16,
        direction: Direction,
    ) -> Vec<GlobalVertexId> {
        let mut out: Vec<_> = self
            .edges
            .iter()
            .filter(|&&(_, l, _)| l == label)
            .filter_map(|&(a, _, b)| match direction {
                Direction::Outgoing => (a == v).then_some(b),
                Direction::Incoming | Direction::Undirected => (b == v).then_some(a),
            })
            .collect();
        out.sort_unstable();
        out
    }
}

fn holding() -> Partitions {
    let mut partitions = Partitions::default();
    for vgp in 0..PARTITIONS {
        partitions.hold_new(Vgp::new(vgp)).unwrap();
    }
    partitions
}

fn check(partitions: &Partitions, model: &Model) -> Result<(), TestCaseError> {
    for &v in &model.vertices {
        for label in 0..LABELS {
            for direction in [Direction::Outgoing, Direction::Incoming] {
                let mut got = partitions
                    .neighbors(v, EdgeLabel::new(label), direction)
                    .unwrap();
                got.sort_unstable();
                prop_assert_eq!(
                    got,
                    model.neighbors(v, label, direction),
                    "{} {:?} {:?}",
                    v,
                    label,
                    direction
                );
            }
        }
    }
    prop_assert_eq!(
        partitions.held().count(),
        usize::try_from(PARTITIONS).unwrap()
    );
    // A ghost lives exactly while an edge crosses to its vertex.
    for vgp in partitions.held() {
        let graph = partitions.graph(vgp).unwrap();
        let ghosts = graph.nodes_with_label(GHOST).count();
        let mut crossing: Vec<GlobalVertexId> = model
            .edges
            .iter()
            .filter_map(|&(a, _, b)| match (a.vgp() == vgp, b.vgp() == vgp) {
                (true, false) => Some(b),
                (false, true) => Some(a),
                _ => None,
            })
            .collect();
        crossing.sort_unstable();
        crossing.dedup();
        prop_assert_eq!(ghosts, crossing.len(), "ghosts of {}", vgp);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn matches_the_model(ops in ops()) {
        let mut partitions = holding();
        let mut model = Model::default();
        for op in ops {
            match op {
                Op::AddNode { vgp } => {
                    let applied = partitions
                        .apply(&Change::AddNode { vgp: Vgp::new(vgp), labels: Vec::new() })
                        .unwrap();
                    let Applied::Added(v) = applied else { panic!("{applied:?}") };
                    prop_assert_eq!(v.vgp(), Vgp::new(vgp));
                    model.vertices.push(v);
                }
                Op::AddEdge { from, label, to } => {
                    let (Some(a), Some(b)) = (model.pick(from), model.pick(to)) else { continue };
                    let ends = Ends::new(a, EdgeLabel::new(label), b);
                    prop_assert_eq!(partitions.apply(&Change::AddEdge(ends)).unwrap(), Applied::Linked);
                    model.edges.push((a, label, b));
                }
                Op::RemoveEdge { from, label, to } => {
                    let (Some(a), Some(b)) = (model.pick(from), model.pick(to)) else { continue };
                    let ends = Ends::new(a, EdgeLabel::new(label), b);
                    let at = model.edges.iter().position(|&e| e == (a, label, b));
                    let expected = if let Some(i) = at {
                        let _: (GlobalVertexId, u16, GlobalVertexId) = model.edges.swap_remove(i);
                        Removed::Gone
                    } else {
                        Removed::Absent
                    };
                    prop_assert_eq!(partitions.apply(&Change::RemoveEdge(ends)).unwrap(), Applied::Unlinked(expected));
                }
                Op::Reopen => {
                    let mut reopened = Partitions::default();
                    for vgp in 0..PARTITIONS {
                        let graph = partitions.release(Vgp::new(vgp)).unwrap();
                        reopened.take(Vgp::new(vgp), graph).unwrap();
                    }
                    partitions = reopened;
                }
            }
            check(&partitions, &model)?;
        }
    }
}

#[test]
fn ghosts_are_not_vertices() {
    let mut partitions = holding();
    let add = |vgp| Change::AddNode {
        vgp: Vgp::new(vgp),
        labels: Vec::new(),
    };
    let Applied::Added(a) = partitions.apply(&add(0)).unwrap() else {
        panic!()
    };
    let Applied::Added(b) = partitions.apply(&add(1)).unwrap() else {
        panic!()
    };
    let follows = EdgeLabel::new(0);
    let _: Applied = partitions
        .apply(&Change::AddEdge(Ends::new(a, follows, b)))
        .unwrap();
    let ghost = partitions
        .graph(Vgp::new(0))
        .unwrap()
        .nodes_with_label(GHOST)
        .next()
        .unwrap();
    let ghost = GlobalVertexId::new(Vgp::new(0), ghost);
    assert_eq!(
        partitions.apply(&Change::AddEdge(Ends::new(a, follows, ghost))),
        Err(Error::Ghost(ghost))
    );
    assert_eq!(
        partitions.neighbors(ghost, follows, Direction::Incoming),
        Err(Error::Ghost(ghost))
    );
    assert_eq!(
        partitions.apply(&Change::AddNode {
            vgp: Vgp::new(0),
            labels: vec![GHOST]
        }),
        Err(Error::ReservedLabel)
    );
}

#[test]
fn an_edge_to_a_vertex_not_there_is_refused_whole() {
    let mut partitions = holding();
    let Applied::Added(a) = partitions
        .apply(&Change::AddNode {
            vgp: Vgp::new(0),
            labels: Vec::new(),
        })
        .unwrap()
    else {
        panic!()
    };
    let before = partitions.clone();
    let elsewhere = GlobalVertexId::new(Vgp::new(PARTITIONS), NodeId::new(0));
    assert!(matches!(
        partitions.apply(&Change::AddEdge(Ends::new(a, EdgeLabel::new(0), elsewhere))),
        Err(Error::Graph { vgp, .. }) if vgp == Vgp::new(PARTITIONS)
    ));
    assert!(
        partitions == before,
        "no ghost was made, and the partition it named is not held"
    );
    assert_eq!(
        partitions.held().count(),
        usize::try_from(PARTITIONS).unwrap()
    );
}

#[test]
fn a_change_holds_the_partitions_it_names() {
    let mut partitions: Partitions = Partitions::default();
    let Applied::Added(a) = partitions
        .apply(&Change::AddNode {
            vgp: Vgp::new(7),
            labels: Vec::new(),
        })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(partitions.held().collect::<Vec<_>>(), [Vgp::new(7)]);
    let right = partitions.split_off(Vgp::new(7));
    assert_eq!(partitions.held().count(), 0);
    assert_eq!(
        right
            .neighbors(a, EdgeLabel::new(0), Direction::Outgoing)
            .unwrap(),
        []
    );
}

/// More of them than are listed at once, with edges of none to a hundred
/// here and elsewhere, and among them a ghost, one gone and one never there.
#[test]
fn many_read_together_find_what_each_does_alone() {
    many_read_together(Change::AddEdge, GraphRead::Neighbors);
    many_read_together(Change::AddEdge, GraphRead::Edges);
    // What an edge carries tells of its ends.
    let carrying = |ends: Ends| {
        let bits = ends.from().to_bits().rotate_left(32) ^ ends.to().to_bits();
        let value = EdgeValue::of(&bits).unwrap();
        Change::AddEdgeWithValue { ends, value }
    };
    many_read_together(carrying, GraphRead::Edges);
}

/// Checks reads that `kind` makes together against each alone, where `link`
/// adds the edges.
fn many_read_together(link: impl Fn(Ends) -> Change, kind: fn(Neighbors) -> GraphRead) {
    let label = EdgeLabel::new(0);
    let mut graph: Partitions = Partitions::default();
    // A partition numbers its nodes from 0.
    let vertex = |vgp, node| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node));
    let near: Vec<_> = (0..150).map(|node| vertex(1, node)).collect();
    let far = vertex(2, 0);
    for of in near.iter().chain([&far]) {
        let labels = Vec::new();
        let added = graph.apply(&Change::AddNode {
            vgp: of.vgp(),
            labels,
        });
        assert_eq!(added, Ok(Applied::Added(*of)), "numbered in turn");
    }
    for (at, from) in near.iter().enumerate() {
        let degree = if at == 70 { 100 } else { at.rem_euclid(5) };
        let others = near.iter().cycle().skip(at).step_by(3).take(degree);
        for to in others.chain([&far]) {
            let edge = link(Ends::new(*from, label, *to));
            let _linked = graph.apply(&edge).unwrap();
        }
    }
    let gone = near.get(65).copied().unwrap();
    let _removed = graph.apply(&Change::RemoveNode(gone)).unwrap();

    // The nodes past those of the vertices: a ghost, and none.
    let of = (0..160).map(|node| vertex(1, node));
    let of = of.chain([far, vertex(9, 0)]);
    let reads: Vec<_> = of
        .map(|of| Neighbors::new(of, label, Direction::Outgoing))
        .map(kind)
        .collect();
    let alone: Vec<_> = reads.iter().map(|read| graph.read(read)).collect();
    let refused = alone.iter().filter(|found| found.is_err()).count();
    assert_eq!(refused, 12, "those that are no vertices");
    assert_eq!(graph.read_each(&reads), alone, "as each alone");
}
