//! Lists of vertices that a part of a transaction read: whatever changes one
//! is in the part's way, and is found out as the shard looks again.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{NodeId, NodeLabel};
use oleaph_codec::Reader;
use oleaph_crypto as _;
use oleaph_graph::{
    Applied, Change, EdgeIntents, GlobalVertexId, Partitions, Past, Place, Removal, Roster,
    Sightings, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
    GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
}

/// What `roster` finds in `graph`.
fn listed(graph: &Partitions, roster: &Roster) -> Vec<GlobalVertexId> {
    Past::since(0).list(graph, roster, (0, |_| true))
}

/// A part that read what `roster` finds in `graph`.
fn having_listed(graph: &Partitions, roster: Roster) -> EdgeIntents {
    let seen = Sightings::NONE.listing(roster, &listed(graph, &roster));
    EdgeIntents::NONE.having_seen(seen)
}

/// A graph of vertices in partitions 0 to 2, each with one of two labels or
/// none.
fn graphs() -> impl Strategy<Value = Partitions> {
    let vertices = proptest::collection::vec((0..3_u16, labels()), 0..8);
    vertices.prop_map(|vertices| {
        let mut graph = Partitions::default();
        for (vgp, labels) in vertices {
            let vgp = Vgp::new(vgp);
            let _added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
        }
        graph
    })
}

fn labels() -> impl Strategy<Value = Vec<NodeLabel>> {
    proptest::option::of(0..2_u16).prop_map(|label| label.map(NodeLabel::new).into_iter().collect())
}

fn rosters() -> impl Strategy<Value = Roster> {
    let label = proptest::option::of(0..2_u16);
    (label, 0..3_u16, 0..3_u16, 1..5_u32).prop_map(|(label, one, other, most)| {
        let partitions = Vgp::new(one.min(other))..=Vgp::new(one.max(other));
        Roster::new(label.map(NodeLabel::new), partitions, most)
    })
}

/// A change to what vertices there are, or to which labels they have.
fn changes() -> impl Strategy<Value = Change> {
    let some = || (0..3_u16, 0..4_u32).prop_map(|(vgp, node)| vertex(vgp, node));
    let label = || (0..2_u16).prop_map(NodeLabel::new);
    prop_oneof![
        (0..3_u16, labels()).prop_map(|(vgp, labels)| Change::AddNode {
            vgp: Vgp::new(vgp),
            labels,
        }),
        (0..3_u16, labels()).prop_map(|(vgp, labels)| Change::PlaceNode {
            place: Place::near([], Vgp::new(vgp)),
            labels,
        }),
        some().prop_map(Change::RemoveNode),
        (some(), label()).prop_map(|(vertex, label)| Change::AddNodeLabel { vertex, label }),
        (some(), label()).prop_map(|(vertex, label)| Change::RemoveNodeLabel { vertex, label }),
    ]
}

/// `change` as a part of a transaction makes it, which is told `made`.
fn as_part(change: &Change, made: Applied) -> EdgeIntents {
    match (change, made) {
        (Change::RemoveNode(vertex), _) => Removal::new(*vertex, []).into(),
        (
            Change::AddNode { labels, .. } | Change::PlaceNode { labels, .. },
            Applied::Added(vertex),
        ) => {
            let adding = EdgeIntents::NONE.adding(vertex);
            labels.iter().fold(adding, |part, label| {
                let label = *label;
                part.owning(&Change::AddNodeLabel { vertex, label })
                    .unwrap()
            })
        }
        _ => EdgeIntents::of(change).unwrap(),
    }
}

proptest! {
    #[test]
    fn what_changes_a_list_is_in_the_way_of_those_that_read_it(
        mut graph in graphs(),
        roster in rosters(),
        change in changes(),
    ) {
        let before = listed(&graph, &roster);
        let part = having_listed(&graph, roster);
        prop_assert!(part.is_read_only() && !part.is_empty());
        prop_assert!(part.reached().eq([roster.partitions()]));
        prop_assert!(graph.bears_out(&part), "at once");
        let mut out = Vec::new();
        part.encode(&mut out).unwrap();
        prop_assert_eq!(EdgeIntents::decode(&mut Reader::new(&out)), Ok(part.clone()));

        if let Ok(made) = graph.apply(&change) {
            let is_alike = listed(&graph, &roster) == before;
            prop_assert_eq!(graph.bears_out(&part), is_alike, "{:?}", change);
            let changing = as_part(&change, made);
            let waits = part.contends(&changing);
            prop_assert_eq!(changing.contends(&part), waits, "either way");
            prop_assert!(is_alike || waits, "a part");
            let alone = EdgeIntents::of(&change);
            let held = part.listed_before(&change) || alone.is_some_and(|alone| part.contends(&alone));
            let removes = matches!(change, Change::RemoveNode(_));
            prop_assert!(is_alike || held || removes, "alone");
        }
    }
}

#[test]
fn a_list_waits_for_nothing_beyond_it() {
    let (person, city) = (NodeLabel::new(0), NodeLabel::new(1));
    let people = Roster::new(Some(person), Vgp::new(1)..=Vgp::new(2), 9);
    let part = having_listed(&Partitions::default(), people);
    let adds = |vgp: u16, label: NodeLabel| Change::AddNode {
        vgp: Vgp::new(vgp),
        labels: vec![label],
    };
    assert!(part.listed_before(&adds(1, person)) && part.listed_before(&adds(2, person)));
    assert!(
        !part.listed_before(&adds(3, person)),
        "in another partition"
    );
    assert!(!part.listed_before(&adds(1, city)), "of another label");
    let labels = |vgp, label| {
        let vertex = vertex(vgp, 0);
        EdgeIntents::of(&Change::AddNodeLabel { vertex, label }).unwrap()
    };
    assert!(part.contends(&labels(2, person)));
    assert!(!part.contends(&labels(3, person)), "in another partition");
    assert!(!part.contends(&labels(2, city)), "of another label");
    let bare = EdgeIntents::NONE.adding(vertex(1, 0));
    assert!(!part.contends(&bare), "of no label");
    let removal = |vgp| EdgeIntents::from(Removal::new(vertex(vgp, 0), []));
    assert!(part.contends(&removal(1)) && !part.contends(&removal(3)));
    assert!(!part.contends(&part), "itself");

    let whole = part.clone();
    assert_eq!(
        part.share(|vgp| vgp == Vgp::new(1)),
        whole,
        "where it starts"
    );
    assert!(part.share(|vgp| vgp == Vgp::new(2)).is_empty());
    assert!(part.reached().eq([Vgp::new(1)..=Vgp::new(2)]));
}
