//! Edges whose ends lie on two shards, against the same edges on one: each
//! shard carries out its half of a change, and what the two hold is what
//! the one would, split between them.
#![expect(
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntent, Ends, Error, Found, GlobalVertexId, GraphRead, MOST_EDGES,
    Partitions, Removal, Removed, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

/// Where the second shard starts.
const MIDDLE: Vgp = Vgp::new(2);

/// Vertices of partitions 0 to 3, two in each, added to `graph`.
fn vertices(graph: &mut Partitions) -> Vec<GlobalVertexId> {
    let add = |vgp| {
        let change = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let Ok(Applied::Added(vertex)) = graph.apply(&change) else {
            panic!("a vertex");
        };
        vertex
    };
    [0, 0, 1, 1, 2, 2, 3, 3].into_iter().map(add).collect()
}

/// The edges of each of `vertices` that `graph` holds, in order.
fn edges(graph: &Partitions, vertices: &[GlobalVertexId]) -> Vec<Option<Vec<Ends>>> {
    let of = |vertex: &GlobalVertexId| {
        let Ok(Found::Incident(mut edges)) = graph.read(&GraphRead::Incident(*vertex, u32::MAX))
        else {
            return None;
        };
        edges.sort_unstable();
        Some(edges)
    };
    vertices.iter().map(of).collect()
}

/// `intent` on the shards that hold its ends: the whole of it on one, or a
/// half on each.
fn on_two(intent: EdgeIntent) -> [Option<EdgeIntent>; 2] {
    let right = |edge: &EdgeIntent| edge.vgps().all(|vgp| vgp >= MIDDLE);
    let left = |edge: &EdgeIntent| edge.vgps().all(|vgp| vgp < MIDDLE);
    let [leaving, entering] = intent.halves();
    let on = |holds: &dyn Fn(&EdgeIntent) -> bool| {
        [intent, leaving, entering]
            .into_iter()
            .find(|edge| holds(edge))
    };
    [on(&left), on(&right)]
}

/// What is done to the vertices.
#[derive(Debug, Clone)]
enum Op {
    Change(bool, usize, u16, usize),
    Drop(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (any::<bool>(), 0..8_usize, 0..2_u16, 0..8_usize)
            .prop_map(|(links, from, label, to)| Op::Change(links, from, label, to)),
        1 => (0..8_usize).prop_map(Op::Drop),
    ]
}

proptest! {
    #[test]
    fn two_shards_hold_what_one_would(ops in proptest::collection::vec(op(), 0..40)) {
        let mut one = Partitions::default();
        let vertices = vertices(&mut one);
        let mut left = one.clone();
        let right = left.split_off(MIDDLE).unwrap();
        let mut two = [left, right];
        for op in ops {
            let (links, from, label, to) = match op {
                Op::Change(links, from, label, to) => (links, from, label, to),
                Op::Drop(at) => {
                    let Ok(whole) = one.removal_of(vertices[at]) else { continue };
                    prop_assert_eq!(one.remove(&whole).unwrap().applied(), Applied::Removed);
                    let halves = [|vgp| vgp < MIDDLE, |vgp| vgp >= MIDDLE];
                    for (shard, holds) in two.iter_mut().zip(halves) {
                        let part = whole.share(holds);
                        prop_assert_eq!(shard.check_removal(&part), Ok(()));
                        let removed = shard.remove(&part).unwrap();
                        let here: Vec<_> = whole.vgps().filter(|vgp| holds(*vgp)).collect();
                        prop_assert_eq!(removed.vgps().collect::<Vec<_>>(), here);
                    }
                    continue;
                }
            };
            let ends = Ends::new(vertices[from], EdgeLabel::new(label), vertices[to]);
            let whole = if links { EdgeIntent::link(ends) } else { EdgeIntent::unlink(ends) };
            let Ok(effect) = one.carry_out(&whole) else { continue };
            for (shard, part) in two.iter_mut().zip(on_two(whole)) {
                let Some(part) = part else { continue };
                let absent = effect.applied() == Applied::Unlinked(Removed::Absent);
                let expected = if absent { Err(Error::Absent) } else { Ok(()) };
                prop_assert_eq!(shard.check(&part), expected, "as the one says");
                prop_assert_eq!(shard.carry_out(&part), Ok(effect.clone()));
            }
        }
        let far = one.split_off(MIDDLE).unwrap();
        for (shard, part) in two.iter().zip([one, far]) {
            prop_assert_eq!(edges(shard, &vertices), edges(&part, &vertices));
        }
    }
}

fn link(graph: &mut Partitions, from: GlobalVertexId, to: GlobalVertexId) {
    let ends = Ends::new(from, EdgeLabel::new(1), to);
    let linked = graph.apply(&Change::AddEdge(ends));
    assert_eq!(linked, Ok(Applied::Linked), "both are there");
}

/// A shard that holds a vertex but not all its edges lead to removes it only
/// as part of a removal that names the rest.
#[test]
fn a_vertex_is_not_removed_from_some_of_its_partitions_alone() {
    let mut graph = Partitions::default();
    let vertices = vertices(&mut graph);
    let (near, far) = (vertices[0], vertices[7]);
    link(&mut graph, near, far);
    link(&mut graph, vertices[2], near);
    let whole = graph.removal_of(near).unwrap();
    let right = graph.split_off(MIDDLE).unwrap();
    let before = graph.clone();
    let scattered = Err(Error::Scattered(near));
    assert_eq!(graph.apply(&Change::RemoveNode(near)), scattered);
    let short = Removal::new(near, [Vgp::new(1)]);
    assert_eq!(graph.check_removal(&short), scattered.map(|_: Applied| ()));
    assert_eq!(graph.remove(&short).unwrap_err(), Error::Scattered(near));
    assert_eq!(graph, before, "nothing changed");
    // The other shard does not hold the vertex, and takes the word for it.
    assert_eq!(right.check_removal(&short.share(|_| false)), Ok(()));
    let part = whole.share(|vgp| vgp < MIDDLE);
    assert_eq!(graph.remove(&part).unwrap().applied(), Applied::Removed);
    assert!(graph.check_removal(&part).is_err(), "gone already");
}

/// A vertex goes in one command up to so many edges, a loop counted at both
/// its ends.
#[test]
fn a_vertex_of_too_many_edges_is_refused() {
    let mut graph = Partitions::default();
    let vertices = vertices(&mut graph);
    let (hub, other) = (vertices[0], vertices[1]);
    for _ in 0..MOST_EDGES {
        link(&mut graph, other, hub);
    }
    assert!(graph.removal_of(hub).is_ok(), "as many as may be");
    link(&mut graph, hub, other);
    let crowded = Err(Error::Crowded(hub));
    assert_eq!(graph.apply(&Change::RemoveNode(hub)), crowded);
    let ends = Ends::new(hub, EdgeLabel::new(1), other);
    let _unlinked = graph.apply(&Change::RemoveEdge(ends)).unwrap();
    assert_eq!(graph.apply(&Change::RemoveNode(hub)), Ok(Applied::Removed));
    assert_eq!(
        graph.neighbors(other, EdgeLabel::new(1), Direction::Outgoing),
        Ok(vec![])
    );
}

#[test]
fn a_vertex_not_there_has_no_half_of_an_edge() {
    let mut graph = Partitions::default();
    let vertices = vertices(&mut graph);
    let (here, elsewhere) = (vertices[0], GlobalVertexId::new(Vgp::new(9), 5.into()));
    let ends = Ends::new(here, EdgeLabel::new(1), elsewhere);
    let [leaving, entering] = EdgeIntent::link(ends).halves();
    assert_eq!(
        graph.check(&leaving),
        Ok(()),
        "the other end is not asked after"
    );
    let missing = graph.check(&entering);
    assert!(matches!(missing, Err(Error::Graph { .. })), "{missing:?}");
    let before = graph.clone();
    assert_eq!(
        graph.carry_out(&entering).unwrap_err(),
        missing.unwrap_err()
    );
    assert_eq!(graph, before, "nothing changed");
}
