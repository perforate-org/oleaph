//! What queries wrote, told of to a graph that is another by now, or by a
//! program that says what no query could.

use std::collections::BTreeMap;

use lara_graph::{EdgeLabel, NodeId, NodeLabel};
use oleaph_gql::{Broken, Changes, Fault, Outline};
use oleaph_graph::{EdgeValue, Ends, GlobalVertexId, Vgp};

use crate::graph::Held;
use crate::written::people;

/// Edits of [`linked`], and how much each writes something of.
const EDITS: &[(&str, usize)] = &[
    ("MATCH (n:Admin) SET n.age = 31", 0),
    ("INSERT (:City)", 1),
    ("MATCH (n:Admin) SET n:City", 1),
    ("MATCH (n:Admin) SET n.age = 32", 1),
    ("MATCH (n:Admin) SET n:City, n.age = 32", 2),
    ("INSERT (:City)-[:KNOWS]->(:City)", 3),
    ("MATCH (:Admin)-[e:KNOWS]->() DELETE e", 2),
    ("MATCH ()-[e:MEETS]->() SET e.age = 2", 1),
    ("MATCH ()-[e:MEETS]->() DELETE e", 1),
    // Its edges go with it.
    ("MATCH (n:Admin) DETACH DELETE n", 1),
];

/// People, two of whom meet: an edge that has a property.
fn linked() -> Held {
    let (mut held, _known) = people();
    let _changes = wrote(
        &mut held,
        "MATCH (a {name: 'Ada'}), (b {name: 'Bob'}) INSERT (a)-[:MEETS {age: 1}]->(b)",
    );
    held
}

/// What `text` changes of `held`, which it does.
fn wrote(held: &mut Held, text: &str) -> Changes {
    let edited = held.edit(text, &BTreeMap::new());
    edited.unwrap_or_else(|failed| panic!("{text}: {failed}")).1
}

/// The bytes of `outline`.
fn bytes(outline: &Outline) -> Vec<u8> {
    let mut bytes = Vec::new();
    outline.encode(&mut bytes).unwrap();
    bytes
}

/// The fault that `outline` comes to over `held`.
fn fault(held: &Held, outline: &Outline) -> Option<Fault> {
    match held.told(outline) {
        Err(Broken::Fault(fault)) => Some(fault),
        _ => None,
    }
}

#[test]
fn it_counts_the_vertices_and_edges_it_says_something_of() {
    assert!(Outline::default().is_empty());
    for (text, len) in EDITS {
        let outline = Outline::of(&wrote(&mut linked(), text));
        assert_eq!(outline.len(), *len, "{text}");
        assert_eq!(outline.is_empty(), *len == 0, "{text}");
    }
}

#[test]
fn a_vertex_removed_alone_is_as_a_query_removes_it() {
    let changes = wrote(&mut linked(), "MATCH (n:Admin) DETACH DELETE n");
    let [vertex] = changes.removed[..] else {
        panic!("{changes:?}");
    };
    assert_eq!(Outline::removing(vertex), Outline::of(&changes));
}

#[test]
fn only_all_of_its_bytes_decode() {
    for (text, _) in EDITS {
        let outline = Outline::of(&wrote(&mut linked(), text));
        let bytes = bytes(&outline);
        assert_eq!(Outline::decode(&bytes).as_ref(), Ok(&outline), "{text}");
        for end in 0..bytes.len() {
            assert!(Outline::decode(&bytes[..end]).is_err(), "{text}: {end}");
        }
        let more = [&bytes[..], &[0]].concat();
        assert!(Outline::decode(&more).is_err(), "{text}: one more");
    }
}

#[test]
fn an_edge_has_a_number_or_has_none() {
    let text = "MATCH ({name: 'Bob'})-[e:KNOWS]->() DELETE e";
    let mut bytes = bytes(&Outline::of(&wrote(&mut linked(), text)));
    // Four kinds without any, one more, how many there are, and the ends.
    let tag = 5 * 4 + 4 + 18;
    assert_eq!(bytes[tag], 0);
    bytes[tag] = 2;
    assert!(Outline::decode(&bytes).is_err());
}

#[test]
fn what_is_gone_by_now_is_not_written() {
    let bob = "MATCH (n {name: 'Bob'}) DETACH DELETE n";
    for (text, meanwhile) in [
        ("MATCH (n {name: 'Bob'}) SET n:City", bob),
        ("MATCH (n {name: 'Bob'}) SET n.age = 1", bob),
        (bob, bob),
        (
            "MATCH (a:Admin), (b {name: 'Bob'}) INSERT (a)-[:KNOWS]->(b)",
            bob,
        ),
        (
            "MATCH (a:Admin), (b {name: 'Bob'}) INSERT (b)-[:KNOWS]->(a)",
            bob,
        ),
        (
            "MATCH ({name: 'Bob'})-[e:KNOWS]->() DELETE e",
            "MATCH ({name: 'Bob'})-[e:KNOWS]->() DELETE e",
        ),
        (
            "MATCH ()-[e:MEETS]->() SET e.age = 2",
            "MATCH ()-[e:MEETS]->() DELETE e",
        ),
        (
            "MATCH ()-[e:MEETS]->() DELETE e",
            "MATCH ()-[e:MEETS]->() DELETE e",
        ),
    ] {
        let mut held = linked();
        let outline = Outline::of(&wrote(&mut held.clone(), text));
        assert!(held.told(&outline).is_ok(), "{text}");
        let _gone = wrote(&mut held, meanwhile);
        assert_eq!(fault(&held, &outline), Some(Fault::Gone), "{text}");
    }
}

#[test]
fn new_labels_and_properties_have_names() {
    let held = linked();
    for text in [
        "INSERT (:Robot)",
        "INSERT (:City {model: 1})",
        "MATCH (n:Admin) SET n:Robot",
        "MATCH (n:Admin) SET n.model = 1",
        "INSERT (:City)-[:MADE]->(:City)",
        "INSERT (:City)-[:MEETS {model: 1}]->(:City)",
        "MATCH ()-[e:MEETS]->() SET e.model = 1",
    ] {
        let outline = Outline::of(&wrote(&mut held.clone(), text));
        assert_eq!(fault(&held, &outline), Some(Fault::Unnamed), "{text}");
    }
}

#[test]
fn what_was_there_may_have_no_name() {
    let mut held = linked();
    held.call(7, &oleaph_gql::Named::NodeLabel("Seven".parse().unwrap()));
    let old = held.clone();
    let robot = "INSERT (:Robot {model: 1})-[:MEETS {model: 1}]->(:City)";
    let _changes = wrote(&mut held, robot);
    for text in [
        "MATCH (n:Robot) SET n:City",
        "MATCH (n:Robot) SET n.age = 1",
        "MATCH (:Robot)-[e:MEETS]->() SET e.age = 1",
        // A program gave this number.
        "MATCH (n:Robot) SET n:Seven",
    ] {
        let outline = Outline::of(&wrote(&mut held.clone(), text));
        let told = held.told_by(&old, &outline);
        assert!(told.is_ok(), "{text}: {told:?}");
    }
}

#[test]
fn a_program_says_only_what_a_query_could() {
    let held = linked();
    let nodes = held.nodes().to_vec();
    let text = "MATCH (a:Admin), (b:City {name: 'Rome'}) INSERT (a)-[:MEETS {age: 1}]->(b)";
    let changes = wrote(&mut held.clone(), text);
    let strange = |change: &dyn Fn(&mut Changes)| {
        let mut told = changes.clone();
        change(&mut told);
        fault(&held, &Outline::of(&told))
    };
    assert_eq!(strange(&|_changes| {}), None);
    let new = GlobalVertexId::new(Vgp::new(u16::MAX), NodeId::new(0));
    let to_new = |to: &mut Changes| {
        let ends = to.linked[0].ends;
        to.linked[0].ends = Ends::new(ends.from(), ends.label(), new);
    };
    assert_eq!(strange(&to_new), Some(Fault::Gone), "one it does not add");
    let removes_new = |to: &mut Changes| to.removed = vec![new];
    assert_eq!(strange(&removes_new), Some(Fault::Gone), "nor takes away");
    let numbered = |to: &mut Changes| {
        to.linked[0].ends = Ends::new(nodes[0], EdgeLabel::new(7), nodes[1]);
    };
    assert_eq!(strange(&numbered), Some(Fault::EdgeProperties));

    // What only a program knows of is under numbers that it gave.
    let value = EdgeValue::of(&7_u32).ok();
    let of_a_name = |to: &mut Changes| to.linked[0].valued = value;
    assert_eq!(strange(&of_a_name), Some(Fault::EdgeProperties));
    let valued = |label, from| {
        strange(&|to: &mut Changes| {
            to.linked[0].ends = Ends::new(from, EdgeLabel::new(label), nodes[1]);
            to.linked[0].valued = value;
        })
    };
    assert_eq!(
        valued(7, nodes[0]),
        None,
        "one that it carries is no property"
    );
    assert_eq!(valued(7, new), Some(Fault::Gone));
}

#[test]
fn a_node_has_each_label_once() {
    let mut held = linked();
    let mut changes = wrote(&mut held, "INSERT (:Person&City)");
    let labels: Vec<NodeLabel> = changes.added[0].labels.clone();
    changes.added[0].labels = vec![labels[1], labels[0], labels[1]];
    let told = held.told(&Outline::of(&changes)).unwrap();
    assert_eq!(told.added[0].labels, labels, "in order, each once");
}

/// [`linked`], with tables of the people and of whom they meet.
fn declared() -> Held {
    let mut held = linked();
    for text in [
        "CREATE TABLE \"Person\" (name TEXT NOT NULL, age INT)",
        "CREATE EDGE TABLE \"MEETS\" (FROM \"Person\" TO \"Person\", age INT NOT NULL)",
    ] {
        held.define(text)
            .unwrap_or_else(|failed| panic!("{text}: {failed}"));
    }
    held
}

#[test]
fn what_a_program_says_keeps_to_the_tables() {
    // What it wrote where nothing was declared.
    let free = linked();
    for (text, why) in [
        ("INSERT (:Person {age: 1})", "Null"),
        ("MATCH (n:Admin) REMOVE n.name", "Null"),
        ("MATCH (n:Admin) SET n.age = 'old'", "Value"),
        ("INSERT (:Person {name: 'Eve', age: 'old'})", "Value"),
        (
            "INSERT (:City {name: 'Oslo'})-[:MEETS {age: 1}]->(:City)",
            "Ends",
        ),
        (
            "MATCH (a:Person), (b:City {name: 'Rome'}) INSERT (a)-[:MEETS {age: 1}]->(b)",
            "Ends",
        ),
        (
            "MATCH (a {name: 'Ada'}), (b {name: 'Bob'}) INSERT (b)-[:MEETS]->(a)",
            "Null",
        ),
        ("MATCH ()-[e:MEETS]->() SET e.age = 'old'", "Value"),
        ("MATCH (n {name: 'Bob'}) REMOVE n:Person", "Ends"),
    ] {
        let outline = Outline::of(&wrote(&mut free.clone(), text));
        assert!(free.told(&outline).is_ok(), "{text}");
        let Some(Fault::Breach(breach)) = fault(&declared(), &outline) else {
            panic!("{text}: it is believed")
        };
        let told = format!("{:?}", breach.why());
        assert!(told.starts_with(why), "{text}: {told}");
    }
}

#[test]
fn edges_that_carry_their_properties_are_told_of() {
    let mut held = linked();
    let table = "CREATE EDGE TABLE \"SINCE\" \
                 (FROM \"Person\" TO \"Person\", year INT STORAGE INLINE)";
    for text in ["CREATE TABLE \"Person\" (name TEXT, age INT)", table] {
        held.define(text)
            .unwrap_or_else(|failed| panic!("{text}: {failed}"));
    }
    let of = "MATCH (a {name: 'Ada'}), (b {name: 'Bob'}) INSERT (a)-[:SINCE {year: 1}]->(b)";
    let other = "MATCH ()-[e:SINCE]->() SET e.year = 2";
    for text in [of, of, other, "MATCH ()-[e:SINCE]->() DELETE e"] {
        let before = held.clone();
        let changes = wrote(&mut held, text);
        let outline = Outline::of(&changes);
        assert_eq!(
            Outline::decode(&bytes(&outline)).as_ref(),
            Ok(&outline),
            "{text}"
        );
        let told = before.told(&outline);
        assert!(told.is_ok(), "{text}: {told:?}");
        assert!(!told.unwrap().is_empty(), "{text}");
    }
}
