//! Edges whose ends lie on two shards, against the same edges on one: each
//! shard carries out its half of a change, and what the two hold is what
//! the one would, split between them.
#![expect(
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::EdgeLabel;
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntent, Ends, Error, GlobalVertexId, Partitions, Removed, Vgp,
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

proptest! {
    #[test]
    fn two_shards_hold_what_one_would(
        changes in proptest::collection::vec((any::<bool>(), 0..8_usize, 0..2_u16, 0..8_usize), 0..40)
    ) {
        let mut one = Partitions::default();
        let vertices = vertices(&mut one);
        let mut left = one.clone();
        let right = left.split_off(MIDDLE);
        let mut two = [left, right];
        for (links, from, label, to) in changes {
            let ends = Ends::new(vertices[from], EdgeLabel::new(label), vertices[to]);
            let whole = if links { EdgeIntent::link(ends) } else { EdgeIntent::unlink(ends) };
            let effect = one.carry_out(&whole).unwrap();
            for (shard, part) in two.iter_mut().zip(on_two(whole)) {
                let Some(part) = part else { continue };
                let absent = effect.applied() == Applied::Unlinked(Removed::Absent);
                let expected = if absent { Err(Error::Absent) } else { Ok(()) };
                prop_assert_eq!(shard.check(&part), expected, "as the one says");
                prop_assert_eq!(shard.carry_out(&part), Ok(effect));
            }
        }
        let far = one.split_off(MIDDLE);
        prop_assert!(two == [one, far], "the same bytes");
    }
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
