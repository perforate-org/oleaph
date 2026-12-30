//! Edges checked and added many at a time: as if one after another.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntent, EdgeIntents, EdgeValue, Ends, Error, GHOST, GlobalVertexId,
    Partitions, Removed, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

/// `count` vertices, one after another in each of three partitions, which
/// each have a graph of their own.
fn vertices(count: u32) -> (Partitions, Vec<GlobalVertexId>) {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let added = (0..count).map(|at| {
        let vgp = Vgp::new(at % 3);
        let labels = Vec::new();
        match partitions.apply(&Change::AddNode { vgp, labels }) {
            Ok(Applied::Added(vertex)) => vertex,
            other => panic!("{other:?}"),
        }
    });
    let added = added.collect();
    (partitions, added)
}

/// Every edge at each of `vertices`, by its other end, in order.
fn all(
    partitions: &Partitions,
    vertices: &[GlobalVertexId],
) -> Vec<Vec<(GlobalVertexId, Option<EdgeValue>)>> {
    let read = |(vertex, label, direction)| {
        let label = EdgeLabel::new(label);
        let mut edges = partitions.edges_directed(vertex, label, direction).unwrap();
        edges.sort_unstable();
        edges
    };
    let labels = |&vertex| {
        (0..3).flat_map(move |label| {
            [Direction::Outgoing, Direction::Incoming].map(|direction| (vertex, label, direction))
        })
    };
    vertices.iter().flat_map(labels).map(read).collect()
}

/// An edge between two of `vertices`, of a label, by their places.
type Drawn = (usize, u16, usize);

/// The ends of an edge, and what it carries: those of label 0 a value.
fn edge(vertices: &[GlobalVertexId], (from, label, to): Drawn) -> (Ends, Option<EdgeValue>) {
    let ends = Ends::new(vertices[from], EdgeLabel::new(label), vertices[to]);
    let value = EdgeValue::of(&u32::try_from(from * to % 5).unwrap()).unwrap();
    (ends, (label == 0).then_some(value))
}

fn link(vertices: &[GlobalVertexId], drawn: Drawn) -> EdgeIntent {
    let (ends, value) = edge(vertices, drawn);
    value.map_or_else(
        || EdgeIntent::link(ends),
        |value| EdgeIntent::link_with_value(ends, value),
    )
}

fn unlink(vertices: &[GlobalVertexId], drawn: Drawn) -> EdgeIntent {
    let (ends, value) = edge(vertices, drawn);
    value.map_or_else(
        || EdgeIntent::unlink(ends),
        |value| EdgeIntent::unlink_with_value(ends, value),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// A part whose edges are carried out together leaves the edges that one
    /// after another would, tells of each, and leaves a ghost for each vertex
    /// it reaches from another partition.
    #[test]
    fn edges_go_together_as_they_do_one_by_one(
        before in proptest::collection::vec((0..12_usize, 0..3_u16, 0..12_usize), 0..60),
        removed in proptest::collection::btree_set(0..60_usize, 0..20),
        some in proptest::collection::vec((0..12_usize, 0..3_u16, 0..12_usize), 0..300),
    ) {
        let (mut one, vertices) = vertices(12);
        let first: EdgeIntents = before.iter().map(|&edge| link(&vertices, edge)).collect();
        for edge in first.iter() {
            let _added = one.carry_out(edge).unwrap();
        }
        let mut together = one.clone();
        let taken = removed.iter().filter_map(|at| before.get(*at));
        let taken = taken.map(|&drawn| unlink(&vertices, drawn));
        let added = some.iter().map(|&edge| link(&vertices, edge));
        let part: EdgeIntents = taken.chain(added).collect();
        prop_assert_eq!(together.check_part(&part, []), Ok(()));

        for edge in part.iter() {
            let _done = one.carry_out(edge).unwrap();
        }
        let mut told = Vec::new();
        together.carry_out_edges(&part, |edge, effect| told.push((*edge, effect.applied())));
        prop_assert_eq!(told.len(), part.iter().count(), "each is told of");
        let linked = told.iter().filter(|(_, applied)| *applied == Applied::Linked);
        prop_assert_eq!(linked.count(), some.len(), "as what it did");
        prop_assert_eq!(all(&together, &vertices), all(&one, &vertices));
        let ghosts = |held: &Partitions| -> Vec<usize> {
            let graphs = held.held().filter_map(|tract| held.graph(tract.first()));
            graphs.map(|graph| graph.nodes_with_label(GHOST).count()).collect()
        };
        prop_assert_eq!(ghosts(&together), ghosts(&one));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Of many edges between the same two vertices, a part that removes some,
    /// by what they carry or whichever is the least, takes and tells of those
    /// that one removal after another would, also where there is none left.
    #[test]
    fn parallel_edges_go_together_as_they_do_one_by_one(
        ends in (0..4_usize, 0..4_usize),
        carried in proptest::collection::vec(0..6_u32, 0..40),
        removed in proptest::collection::vec(proptest::option::of(0..8_u32), 1..50),
    ) {
        let (mut one, vertices) = vertices(4);
        let ends = Ends::new(vertices[ends.0], EdgeLabel::new(0), vertices[ends.1]);
        let value = |of: u32| EdgeValue::of(&of).unwrap();
        for of in carried {
            let _added = one.carry_out(&EdgeIntent::link_with_value(ends, value(of))).unwrap();
        }
        let mut together = one.clone();
        let part: EdgeIntents = removed
            .into_iter()
            .map(|of| {
                of.map_or_else(
                    || EdgeIntent::unlink(ends),
                    |of| EdgeIntent::unlink_with_value(ends, value(of)),
                )
            })
            .collect();

        let alone = part.iter().map(|edge| one.carry_out(edge));
        let alone: Result<Vec<_>, _> = alone.collect();
        let done = alone.unwrap();
        let met = done.iter().all(|effect| effect.applied() != Applied::Unlinked(Removed::Absent));
        prop_assert_eq!(together.check_part(&part, []).is_ok(), met, "as many as there are");
        let mut told = Vec::new();
        together.carry_out_edges(&part, |_, effect| told.push(effect.clone()));
        prop_assert_eq!(told, done);
        prop_assert_eq!(all(&together, &vertices), all(&one, &vertices));
    }
}

/// What is wrong with any edge of a part refuses it, wherever it comes.
#[test]
fn one_edge_that_cannot_be_added_refuses_the_part() {
    let (partitions, vertices) = vertices(6);
    let good: Vec<EdgeIntent> = (0..6).map(|at| link(&vertices, (at, 1, 5 - at))).collect();
    let checked = |bad: EdgeIntent| {
        let part: EdgeIntents = good.iter().copied().chain([bad]).collect();
        partitions.check_part(&part, [])
    };
    let [first, last] = [0, 5].map(|at| vertices[at]);
    let label = EdgeLabel::new(1);
    assert_eq!(
        checked(EdgeIntent::link(Ends::new(last, label, first))),
        Ok(())
    );
    for vgp in [0, 2, 7] {
        let missing = GlobalVertexId::new(Vgp::new(vgp), 99_u32.into());
        for ends in [
            Ends::new(first, label, missing),
            Ends::new(missing, label, last),
        ] {
            let refused = checked(EdgeIntent::link(ends));
            let unknown = Error::Graph {
                vgp: missing.vgp(),
                source: lara_graph::Error::UnknownNode,
            };
            assert_eq!(refused, Err(unknown), "{ends:?}");
        }
    }
    let value = EdgeValue::of(&1_u32).unwrap();
    let valued = EdgeIntent::link_with_value(Ends::new(first, label, last), value);
    let mistyped = |refused| {
        matches!(
            refused,
            Err(Error::Graph {
                source: lara_graph::Error::WrongKind,
                ..
            })
        )
    };
    assert!(mistyped(checked(valued)), "one label carries one type");
    let absent = EdgeIntent::unlink(Ends::new(first, label, last));
    let absent = EdgeIntents::from_iter([absent, EdgeIntent::link(absent.ends())]);
    assert_eq!(
        partitions.check_part(&absent, []),
        Err(Error::Absent),
        "removed before it is added"
    );
}

/// What edges promised before take of a vertex, those of a part do not get.
#[test]
fn a_part_leaves_room_for_what_is_promised() {
    let (partitions, vertices) = vertices(4);
    let [from, to] = [0, 3].map(|at| vertices[at]);
    let room = partitions
        .graph(from.vgp())
        .unwrap()
        .label_room(from.node());
    let room = u16::try_from(room).unwrap();
    let links = |labels: std::ops::Range<u16>| -> EdgeIntents {
        labels
            .map(|label| EdgeIntent::link(Ends::new(from, EdgeLabel::new(label), to)))
            .collect()
    };
    assert_eq!(
        partitions.check_part(&links(0..room), []),
        Ok(()),
        "as many as fit"
    );
    let full = Err(Error::Graph {
        vgp: from.vgp(),
        source: lara_graph::Error::TooManyKeys,
    });
    assert_eq!(
        partitions.check_part(&links(0..room + 1), []),
        full,
        "one more"
    );
    let promised = links(0..100);
    let beside = |labels| partitions.check_part(&links(labels), promised.iter());
    assert_eq!(beside(100..room), Ok(()), "beside those promised");
    assert_eq!(beside(100..room + 1), full, "one more than is left");
    assert_eq!(beside(0..room), Ok(()), "of the same labels");
}
