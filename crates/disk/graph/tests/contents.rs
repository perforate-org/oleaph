//! What a vertex has of its own, its labels and its properties, as changes
//! leave it and as they answer.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::low_level::LowLevel;
use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel, Value};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    AnyProperty, Applied, Change, Draft, EdgeIntents, Ends, Error, Found, GHOST, GlobalVertexId,
    GraphRead, Labeled, Partitions, PropertyType, PropertyValue, Removed, Vgp,
};
use oleaph_pages as _;
use proptest as _;
use tempfile as _;
use thiserror as _;

const AGE: AnyProperty = AnyProperty::new(0);
const PERSON: NodeLabel = NodeLabel::new(0);
const CITY: NodeLabel = NodeLabel::new(1);
/// The property vertices are refused, as the graph has no place for it past
/// that of ghosts.
const RESERVED: AnyProperty = AnyProperty::new(u16::MAX);

fn vertex(partitions: &mut Partitions, vgp: u32) -> GlobalVertexId {
    let vgp = Vgp::new(vgp);
    let labels = Vec::new();
    match partitions.apply(&Change::AddNode { vgp, labels }) {
        Ok(Applied::Added(vertex)) => vertex,
        other => panic!("{other:?}"),
    }
}

fn set<V: Value>(vertex: GlobalVertexId, property: AnyProperty, value: &V) -> Change {
    Change::SetProperty {
        vertex,
        property,
        value: PropertyValue::of(value).unwrap(),
    }
}

fn remove<V: Value>(vertex: GlobalVertexId, property: AnyProperty) -> Change {
    Change::RemoveProperty {
        vertex,
        property,
        of: PropertyType::of::<V>().unwrap(),
    }
}

/// A shard with one vertex.
fn one() -> (Partitions, GlobalVertexId) {
    let mut partitions = Partitions::default();
    let alice = vertex(&mut partitions, 1);
    (partitions, alice)
}

#[test]
fn a_value_replaces_the_one_before_and_answers_it() {
    let (mut partitions, alice) = one();
    let value = |age: u32| Some(PropertyValue::of(&age).unwrap());
    assert_eq!(partitions.property(alice, AGE), Ok(None), "never set");
    let first = partitions.apply(&set(alice, AGE, &30_u32));
    assert_eq!(first, Ok(Applied::Valued(None)));
    let second = partitions.apply(&set(alice, AGE, &31_u32));
    assert_eq!(second, Ok(Applied::Valued(value(30))));
    assert_eq!(partitions.property(alice, AGE), Ok(value(31)));
    let bob = vertex(&mut partitions, 1);
    assert_eq!(partitions.property(bob, AGE), Ok(None), "another vertex");
    let removed = partitions.apply(&remove::<u32>(alice, AGE));
    assert_eq!(removed, Ok(Applied::Valued(value(31))));
    let again = partitions.apply(&remove::<u32>(alice, AGE));
    assert_eq!(again, Ok(Applied::Valued(None)), "nothing left");
    assert_eq!(partitions.property(alice, AGE), Ok(None));
}

#[test]
fn a_property_keeps_the_type_of_its_first_value() {
    let (mut partitions, alice) = one();
    let _set = partitions.apply(&set(alice, AGE, &30_u32)).unwrap();
    for change in [
        set(alice, AGE, &30_i32),
        set(alice, AGE, &30_u64),
        remove::<i32>(alice, AGE),
        remove::<u64>(alice, AGE),
    ] {
        let refused = partitions.apply(&change);
        assert!(matches!(refused, Err(Error::Graph { .. })), "{refused:?}");
    }
    let kept = partitions.property(alice, AGE).unwrap().unwrap();
    assert_eq!(kept.read::<u32>(), Some(30), "as it was");
}

#[test]
fn a_label_is_given_and_taken_once() {
    let (mut partitions, alice) = one();
    let vertex = alice;
    let label = PERSON;
    let mut apply = |change| partitions.apply(&change);
    let give = |given| Change::AddNodeLabel {
        vertex,
        label: given,
    };
    assert_eq!(apply(give(CITY)), Ok(Applied::Labeled(Labeled::New)));
    assert_eq!(apply(give(label)), Ok(Applied::Labeled(Labeled::New)));
    assert_eq!(apply(give(label)), Ok(Applied::Labeled(Labeled::Already)));
    let take = || Change::RemoveNodeLabel { vertex, label };
    assert_eq!(apply(take()), Ok(Applied::Unlabeled(Removed::Gone)));
    assert_eq!(apply(take()), Ok(Applied::Unlabeled(Removed::Absent)));
    assert_eq!(partitions.node_labels(alice), Ok(vec![CITY]));
}

#[test]
fn what_ghosts_have_is_refused_to_vertices() {
    let (mut partitions, alice) = one();
    let mut apply = |change| partitions.apply(&change);
    let property = Err(Error::ReservedProperty);
    assert_eq!(apply(set(alice, RESERVED, &7_u64)), property);
    assert_eq!(apply(remove::<u64>(alice, RESERVED)), property);
    let (vertex, label) = (alice, GHOST);
    let labeled = Err(Error::ReservedLabel);
    assert_eq!(apply(Change::AddNodeLabel { vertex, label }), labeled);
    assert_eq!(apply(Change::RemoveNodeLabel { vertex, label }), labeled);
    let read = partitions.property(alice, RESERVED);
    assert_eq!(read, Err(Error::ReservedProperty));
}

/// An edge to a vertex of another graph leaves a ghost beside the vertex,
/// which takes no number of its partition's: the next vertex has it.
#[test]
fn a_ghost_has_no_number() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let [alice, bob] = [1, 2].map(|vgp| vertex(&mut partitions, vgp));
    let follows = EdgeLabel::new(0);
    let linked = partitions.apply(&Change::AddEdge(Ends::new(alice, follows, bob)));
    assert_eq!(linked, Ok(Applied::Linked));
    let next = GlobalVertexId::new(Vgp::new(1), NodeId::new(1));
    let refused = partitions.apply(&set(next, AGE, &1_u32));
    assert!(matches!(refused, Err(Error::Graph { .. })), "{refused:?}");
    assert_eq!(vertex(&mut partitions, 1), next);
    let found = partitions.neighbors(alice, follows, Direction::Outgoing);
    assert_eq!(found, Ok(vec![bob]));
}

/// A number that a part keeps is no vertex to change or read, until the part
/// is decided.
#[test]
fn a_number_kept_is_no_vertex_to_change() {
    let (mut partitions, alice) = one();
    let kept = GlobalVertexId::new(alice.vgp(), NodeId::new(1));
    let mut draft = Draft::over(&partitions);
    draft.reserve(&EdgeIntents::NONE.adding(kept)).unwrap();
    let _none = draft.into_drafted().adopt_into(&mut partitions);
    let (vertex, label) = (kept, PERSON);
    for change in [
        set(kept, AGE, &1_u32),
        remove::<u32>(kept, AGE),
        Change::AddNodeLabel { vertex, label },
        Change::RemoveNodeLabel { vertex, label },
        Change::AddEdge(Ends::new(alice, EdgeLabel::new(0), kept)),
    ] {
        assert_eq!(partitions.apply(&change), Err(Error::Ghost(kept)));
    }
    assert_eq!(partitions.property(kept, AGE), Err(Error::Ghost(kept)));
    assert_eq!(partitions.node_labels(kept), Err(Error::Ghost(kept)));
}

#[test]
fn a_vertex_not_there_is_neither_changed_nor_read() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let _alice = vertex(&mut partitions, 1);
    let before = partitions.clone();
    let elsewhere = Vgp::new(5);
    let nobody = [Vgp::new(1), elsewhere].map(|vgp| GlobalVertexId::new(vgp, NodeId::new(9)));
    for vertex in nobody {
        let label = PERSON;
        for change in [
            set(vertex, AGE, &1_u32),
            remove::<u32>(vertex, AGE),
            Change::AddNodeLabel { vertex, label },
            Change::RemoveNodeLabel { vertex, label },
        ] {
            let refused = partitions.apply(&change);
            assert!(matches!(refused, Err(Error::Graph { .. })), "{refused:?}");
        }
    }
    assert!(partitions == before, "nothing changed, nor is more held");
    let [_, away] = nobody;
    let unheld = Error::Unheld(elsewhere);
    assert_eq!(partitions.property(away, AGE), Err(unheld));
    assert_eq!(partitions.node_labels(away), Err(unheld));
}

/// Whoever routes a change sends it where its vertex lives.
#[test]
fn a_change_names_its_vertexs_partition() {
    let (_, alice) = one();
    let (vertex, label) = (alice, PERSON);
    for change in [
        set(alice, AGE, &1_u32),
        remove::<u32>(alice, AGE),
        Change::AddNodeLabel { vertex, label },
        Change::RemoveNodeLabel { vertex, label },
    ] {
        assert_eq!(change.vgps().collect::<Vec<_>>(), [Vgp::new(1)]);
        assert_eq!(change.intent(), None);
    }
}

/// Every property up to the last one declared is looked at as a node goes, so
/// those of a graph reach no further than its vertices' do: which vertex each
/// node is has the first.
#[test]
fn what_names_the_nodes_leaves_the_properties_as_few_as_they_were() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let [alice, bob] = [1, 2].map(|vgp| vertex(&mut partitions, vgp));
    let linked = partitions.apply(&Change::AddEdge(Ends::new(alice, EdgeLabel::new(0), bob)));
    assert_eq!(linked, Ok(Applied::Linked));
    let kept = |held: &Partitions| {
        let graph = held.graph(alice.vgp()).unwrap();
        LowLevel::new(graph).columns().collect::<Vec<_>>()
    };
    assert_eq!(kept(&partitions), [0], "the names");
    let last = AnyProperty::new(u16::MAX - 1);
    for (property, value) in [(AGE, 30_u32), (last, 7)] {
        let set = partitions.apply(&set(alice, property, &value));
        assert_eq!(set, Ok(Applied::Valued(None)), "none before");
        let value = PropertyValue::of(&value).unwrap();
        assert_eq!(partitions.property(alice, property), Ok(Some(value)));
    }
    assert_eq!(kept(&partitions), [0, 1, u16::MAX], "each one further");
    let value = |value: u32| PropertyValue::of(&value).unwrap();
    let all = |of: &Partitions, vertex| of.read(&GraphRead::Properties(vertex));
    let both = vec![(AGE, value(30)), (last, value(7))];
    assert_eq!(all(&partitions, alice), Ok(Found::Properties(both)));
    let _removed = partitions.apply(&remove::<u32>(alice, AGE)).unwrap();
    let one = vec![(last, value(7))];
    assert_eq!(all(&partitions, alice), Ok(Found::Properties(one)));
}

#[test]
fn a_partition_tells_the_next_number_and_the_bytes_it_takes() {
    let (mut partitions, alice) = one();
    let room = |of: &Partitions, vgp| match of.read(&GraphRead::Room(vgp)) {
        Ok(Found::Room { next, bytes }) => (next, bytes),
        other => panic!("{other:?}"),
    };
    let (next, bytes) = room(&partitions, alice.vgp());
    assert_eq!(next, 1);
    assert!(bytes > 0, "a vertex takes some");
    // Of a partition in the same graph.
    let bob = vertex(&mut partitions, 2);
    assert_eq!(room(&partitions, alice.vgp()), (1, bytes), "its own alone");
    assert_eq!(room(&partitions, bob.vgp()), (1, bytes));
    assert_eq!(room(&partitions, Vgp::new(3)), (0, 0), "none there");
    let linked = partitions.apply(&Change::AddEdge(Ends::new(alice, EdgeLabel::new(0), bob)));
    assert_eq!(linked, Ok(Applied::Linked));
    for vertex in [alice, bob] {
        assert!(
            room(&partitions, vertex.vgp()).1 > bytes,
            "an edge, at both"
        );
    }
}

#[test]
fn the_properties_of_many_vertices_are_what_each_has() {
    let mut partitions = Partitions::default();
    let vertices = [1, 1, 2, 1].map(|vgp| vertex(&mut partitions, vgp));
    let other = AnyProperty::new(9);
    for (nth, vertex) in (0_u32..).zip(vertices) {
        let _set = partitions.apply(&set(vertex, AGE, &nth)).unwrap();
        if nth % 2 == 1 {
            let _beside = partitions.apply(&set(vertex, other, &true)).unwrap();
        }
    }
    let missing = GlobalVertexId::new(Vgp::new(1), NodeId::new(77));
    let all = vertices.into_iter().chain([missing]);
    let reads: Vec<_> = all.map(GraphRead::Properties).collect();
    let each = partitions.read_each(&reads);
    let one_by_one: Vec<_> = reads
        .iter()
        .map(|read| partitions.read_each(&[*read]))
        .collect();
    assert_eq!(each, one_by_one.concat());
    let last = [
        (AGE, PropertyValue::of(&3_u32)),
        (other, PropertyValue::of(&true)),
    ];
    let last = last.map(|(property, value)| (property, value.unwrap()));
    assert_eq!(each[3], Ok(Found::Properties(last.to_vec())));
    assert!(each[4].is_err(), "there is no such vertex");
}

#[test]
fn a_vertex_gone_is_told_from_one_that_never_was() {
    let (mut partitions, alice) = one();
    let bob = vertex(&mut partitions, 1);
    let removal = partitions.removal_of(alice).unwrap();
    let _removed = partitions.remove(&removal).unwrap();
    let source = |of| match partitions.node_labels(of) {
        Err(Error::Graph { source, .. }) => Some(source),
        _ => None,
    };
    assert_eq!(source(alice), Some(lara_graph::Error::Deleted));
    assert_eq!(source(bob), None, "it is there");
    let never = GlobalVertexId::new(bob.vgp(), NodeId::new(2));
    assert_eq!(source(never), Some(lara_graph::Error::UnknownNode));
}
