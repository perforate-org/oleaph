//! Edges promised to a vertex before they are added: each has room when it
//! is, or is refused before it is promised.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::EdgeLabel;
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntent, Effect, Ends, Error, GlobalVertexId, Partitions, Vgp, Writing,
};
use oleaph_pages as _;
use proptest as _;
use tempfile as _;
use thiserror as _;

fn add(partitions: &mut Partitions, vgp: u32) -> GlobalVertexId {
    let vgp = Vgp::new(vgp);
    let labels = Vec::new();
    let applied = partitions.apply(&Change::AddNode { vgp, labels });
    let Ok(Applied::Added(vertex)) = applied else {
        panic!("{applied:?}");
    };
    vertex
}

/// Promises edges from `from` to `to`, one of each of `labels`, until one
/// is refused: those promised, and why the next was not.
fn promise(
    partitions: &Partitions,
    (from, to): (GlobalVertexId, GlobalVertexId),
    labels: impl Iterator<Item = u16>,
) -> (Vec<EdgeIntent>, Option<Error>) {
    let mut promised = Vec::new();
    for label in labels {
        let [leaving, _] = EdgeIntent::link(Ends::new(from, EdgeLabel::new(label), to)).halves();
        if let Err(error) = partitions.check_room(&leaving, &promised.iter().collect::<Vec<_>>()) {
            return (promised, Some(error));
        }
        promised.push(leaving);
    }
    (promised, None)
}

/// A vertex filled until it takes only a few labels more is promised no
/// more than those, and takes them all: also where the first partition of
/// its graph is another.
#[test]
fn a_vertex_takes_every_edge_promised_to_it() {
    takes_every_edge_promised(Partitions::default());
    let mut apart = Partitions::default();
    apart.cover(Vec::new());
    takes_every_edge_promised(apart);
}

fn takes_every_edge_promised(mut partitions: Partitions) {
    let [from, near] = [3, 0].map(|vgp| add(&mut partitions, vgp));
    let far = add(&mut partitions, 9);
    let left = |held: &Partitions| {
        let graph = held.graph(from.vgp());
        graph.map_or(0, |graph| graph.label_room(from.node()))
    };
    // Labels downwards split a full leaf in half each time, so that few of
    // them fill the vertex.
    let mut labels = (0..=u16::MAX).rev();
    while left(&partitions) > 3 {
        let label = EdgeLabel::new(labels.next().unwrap());
        for ends in [Ends::new(from, label, near), Ends::new(near, label, from)] {
            assert_eq!(
                partitions.apply(&Change::AddEdge(ends)),
                Ok(Applied::Linked),
                "{ends:?}"
            );
        }
    }
    let (promised, refused) = promise(&partitions, (from, far), 0..10);
    let full = Error::Graph {
        vgp: from.vgp(),
        source: lara_graph::Error::TooManyKeys,
    };
    assert_eq!((promised.len(), refused), (3, Some(full)), "as many as fit");
    for intent in &promised {
        let carried_out = partitions.carry_out(intent);
        let carried_out = carried_out.as_ref().map(Effect::applied);
        assert_eq!(carried_out, Ok(Applied::Linked), "{intent:?}");
    }
}

/// An edge that has no room at one of its ends is at neither, also where
/// the graph of the other took it.
#[test]
fn an_edge_refused_in_one_graph_leaves_the_other() {
    let mut partitions = Partitions::default();
    let near = add(&mut partitions, 0);
    let [full, beside] = [9, 9].map(|vgp| add(&mut partitions, vgp));
    partitions.cut(full.vgp()).unwrap();
    for vgp in [near.vgp(), full.vgp()] {
        while partitions.write(vgp, u32::MAX).unwrap() == Writing::On {}
    }
    let mut labels = (0..=u16::MAX).rev().map(EdgeLabel::new);
    let mut add_next = |held: &mut Partitions| {
        let label = labels.next().unwrap();
        held.apply(&Change::AddEdge(Ends::new(full, label, beside)))
    };
    while add_next(&mut partitions).is_ok() {}
    let before = partitions.clone();
    let link = EdgeIntent::link(Ends::new(near, EdgeLabel::new(0), full));
    let mut done = Vec::new();
    partitions.carry_out_edges(&link.into(), |intent, _| done.push(*intent));
    assert_eq!(done, [], "it is at neither");
    let leaving = |held: &Partitions| {
        let graph = held.graph(near.vgp()).unwrap();
        graph.neighbors(near.node(), EdgeLabel::<()>::new(0)).len()
    };
    let left = [&partitions, &before].map(leaving);
    assert_eq!(left, [0, 0], "nor half of it");
}

/// Only edges of new labels at the vertex, in its partition, count.
#[test]
fn edges_elsewhere_or_alike_take_no_room() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let [from, near] = [0, 0].map(|vgp| add(&mut partitions, vgp));
    let far = add(&mut partitions, 9);
    let (promised, refused) = promise(&partitions, (from, far), 0..600);
    // The ghost of the far end has a little less room than the vertex.
    assert!(refused.is_some(), "a vertex takes some 500 labels");
    let beside: Vec<&EdgeIntent> = promised.iter().collect();
    let room = |ends: Ends| partitions.check_room(&EdgeIntent::link(ends), &beside);
    let new = EdgeLabel::new(600);
    assert_eq!(room(Ends::new(near, new, near)), Ok(()), "another vertex");
    let [_, entering] = EdgeIntent::link(Ends::new(from, new, far)).halves();
    let other = partitions.check_room(&entering, &beside);
    assert_eq!(other, Ok(()), "another partition");
    assert_eq!(
        room(Ends::new(from, EdgeLabel::new(0), near)),
        Ok(()),
        "a label it has"
    );
    let more: Vec<EdgeIntent> = (500..510)
        .map(|label| EdgeIntent::link(Ends::new(from, EdgeLabel::new(label), near)))
        .collect();
    let all: Vec<&EdgeIntent> = promised.iter().chain(&more).collect();
    let ends = Ends::new(from, new, near);
    assert!(
        partitions
            .check_room(&EdgeIntent::link(ends), &all)
            .is_err()
    );
    assert_eq!(
        partitions.check_room(&EdgeIntent::unlink(ends), &all),
        Ok(())
    );
    let unheld = Ends::new(GlobalVertexId::new(Vgp::new(4), far.node()), new, far);
    assert_eq!(room(unheld), Err(Error::Unheld(Vgp::new(4))));
}

/// Writing a cut graph afresh takes as many more steps as its edges take
/// longer than its vertices: a step then takes about as long in all of it.
#[test]
fn an_edge_counts_for_many_vertices_as_a_graph_is_written_afresh() {
    let steps = |edges: usize| {
        let mut partitions = Partitions::default();
        let vertices: Vec<_> = (0..200).map(|_| add(&mut partitions, 0)).collect();
        let _beside = add(&mut partitions, 1);
        let ring = vertices.iter().zip(vertices.iter().cycle().skip(1));
        for (from, to) in ring.take(edges) {
            let ends = Ends::new(*from, EdgeLabel::new(0), *to);
            let _linked = partitions.apply(&Change::AddEdge(ends)).unwrap();
        }
        partitions.cut(Vgp::new(1)).unwrap();
        let mut steps = 1;
        while partitions.write(Vgp::new(0), 1 << 10).unwrap() == Writing::On {
            steps += 1;
        }
        steps
    };
    let (bare, linked) = (steps(0), steps(200));
    assert!(bare < 3, "200 vertices in {bare}");
    assert!(linked >= 6, "200 edges in {linked}");
}
