//! Nodes that a query says the ids of.

use std::collections::BTreeMap;

use oleaph_gql::{Answer, Edit, Parsed, Value};
use oleaph_graph::{GlobalVertexId, Vgp};

use crate::graph::{Failed, Held};
use crate::written::people;

/// Queries with Bob's id as `$bob` and Rome's as `$rome`, their rows, and how
/// often all nodes are looked at for them.
const ANSWERS: &[(&str, &str, usize)] = &[
    (
        "MATCH (a) WHERE ELEMENT_ID(a) = $bob RETURN a.name",
        "Bob",
        0,
    ),
    (
        "MATCH (a) WHERE $bob = ELEMENT_ID(a) RETURN a.name",
        "Bob",
        0,
    ),
    (
        "MATCH (a:Person) WHERE ELEMENT_ID(a) = $bob RETURN a.name",
        "Bob",
        0,
    ),
    (
        "MATCH (a:Person) WHERE ELEMENT_ID(a) = $rome RETURN a.name",
        "",
        0,
    ),
    (
        "MATCH (a) WHERE a.age = 25 AND (ELEMENT_ID(a) = $bob AND a.name <> 'Ada') RETURN a.name",
        "Bob",
        0,
    ),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:LIVES]->(c) WHERE ELEMENT_ID(a) = $bob RETURN b.name, c.name",
        "Cyd, Oslo",
        0,
    ),
    // One that is asked for twice is one.
    (
        "MATCH (a) WHERE ELEMENT_ID(a) IN ($rome, $bob, NULL, $bob, 7) RETURN a.name",
        "Bob; Rome",
        0,
    ),
    (
        "MATCH (a), (b) WHERE ELEMENT_ID(a) IN ($bob, $rome) AND ELEMENT_ID(b) IN ($bob, $rome) \
         RETURN a.name, b.name",
        "Bob, Bob; Bob, Rome; Rome, Bob; Rome, Rome",
        0,
    ),
    (
        "MATCH (a), (b) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = $rome RETURN a.name, b.name",
        "Bob, Rome",
        0,
    ),
    (
        "FOR id IN [$rome, $bob, $rome] MATCH (a) WHERE ELEMENT_ID(a) = id RETURN a.name",
        "Bob; Rome; Rome",
        0,
    ),
    (
        "MATCH (a) WHERE ELEMENT_ID(a) = $bob \
         OPTIONAL MATCH (b) WHERE ELEMENT_ID(b) = $rome RETURN a.name, b.name",
        "Bob, Rome",
        0,
    ),
    // Not one node, or not one that is known by then.
    (
        "MATCH (a) WHERE ELEMENT_ID(a) = $bob OR a.name = 'Rome' RETURN a.name",
        "Bob; Rome",
        1,
    ),
    (
        "MATCH (a) WHERE ELEMENT_ID(a) = ELEMENT_ID(a) AND a.name = 'Bob' RETURN a.name",
        "Bob",
        1,
    ),
    (
        "MATCH (a:Nobody) WHERE ELEMENT_ID(a) = $bob RETURN a.name",
        "",
        0,
    ),
];

/// A way to ask a graph a query.
type Ask = fn(&Held, &str, &BTreeMap<String, Value>) -> Result<Answer, Failed>;

/// The graph, and the id of the node called `name` in it.
fn known() -> (Held, impl Fn(&str) -> u64) {
    let (held, known) = people();
    let id = move |name: &str| {
        *known
            .iter()
            .find(|(_, called)| ***called == *name)
            .unwrap()
            .0
    };
    (held, id)
}

pub(crate) fn rows(answer: &Answer) -> String {
    let rows = answer.rows().iter().map(|row| {
        let row = row.iter().map(|value| {
            let Value::Text(name) = value else {
                panic!("no name: {value:?}")
            };
            name.as_str()
        });
        row.collect::<Vec<_>>().join(", ")
    });
    let mut rows: Vec<_> = rows.collect();
    rows.sort();
    rows.join("; ")
}

#[test]
fn a_node_whose_id_is_told_is_found_without_a_look_at_all() {
    let asks: [Ask; 2] = [Held::gql, Held::spread];
    for ask in asks {
        for (text, wanted, scans) in ANSWERS {
            let (held, id) = known();
            let parameters = [("bob", "Bob"), ("rome", "Rome")];
            let parameters =
                parameters.map(|(name, who)| (name.to_owned(), Value::Uint64(id(who))));
            let answer = ask(&held, text, &parameters.into()).unwrap();
            assert_eq!(
                (rows(&answer).as_str(), held.scans()),
                (*wanted, *scans),
                "{text}"
            );
        }
    }
}

/// Queries of edges, their rows, and how often edges are looked at for them
/// whatever they lead to: once for each way, and for those with properties
/// apart. On two shards, those of Bob are looked at again, for the shard that
/// has whom he knows.
const EDGES: &[(&str, &str, [usize; 2])] = &[
    (
        "MATCH (a)-[:LIVES]->(b) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = $rome \
         RETURN a.name, b.name",
        "Bob, Rome",
        [0; 2],
    ),
    (
        "MATCH (b)<-[:LIVES]-(a) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = $rome \
         RETURN a.name, b.name",
        "Bob, Rome",
        [0; 2],
    ),
    (
        "MATCH (a)-[:LIVES]->(b) WHERE ELEMENT_ID(a) = $rome AND ELEMENT_ID(b) = $bob \
         RETURN a.name",
        "",
        [0; 2],
    ),
    (
        "MATCH (a)-[:LIVES]->(b) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = NULL \
         RETURN a.name",
        "",
        [0; 2],
    ),
    (
        "MATCH (b)<-[:LIVES]-(a) WHERE ELEMENT_ID(b) = $rome AND ELEMENT_ID(a) = $bob + 1000 \
         RETURN b.name",
        "",
        [0; 2],
    ),
    (
        "MATCH (a) WHERE ELEMENT_ID(a) = $bob MATCH (b) WHERE ELEMENT_ID(b) = $rome \
         OPTIONAL MATCH (a)-[e:KNOWS]->(b) RETURN CASE WHEN e IS NULL THEN 'no' END AS known",
        "no",
        [0; 2],
    ),
    // Edges that may go either way, or by any name, and those of a triangle.
    (
        "MATCH (a)-[:KNOWS]-(b) WHERE ELEMENT_ID(a) = $bob AND b.name = 'Ada' RETURN b.name",
        "Ada",
        [6; 2],
    ),
    (
        "MATCH (a)-[]->(b) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = $rome RETURN b.name",
        "Rome",
        [1; 2],
    ),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c), (a)-[:KNOWS]->(c) \
         WHERE ELEMENT_ID(a) = $bob - $bob + $bob RETURN c.name",
        "",
        [6, 12],
    ),
];

#[test]
fn an_edge_between_two_nodes_is_found_without_a_look_at_the_others() {
    let asks: [Ask; 2] = [Held::gql, Held::spread];
    for (text, wanted, looks) in EDGES {
        for (ask, sides) in asks.into_iter().zip(looks) {
            let (held, id) = known();
            let parameters = [("bob", "Bob"), ("rome", "Rome")];
            let parameters =
                parameters.map(|(name, who)| (name.to_owned(), Value::Uint64(id(who))));
            let answer = ask(&held, text, &parameters.into()).unwrap();
            let found = (rows(&answer), held.sides(), held.scans());
            assert_eq!(found, ((*wanted).to_owned(), *sides, 0), "{text}");
        }
    }
}

#[test]
fn an_id_of_no_node_finds_none() {
    let (held, ids) = known();
    let bob = ids("Bob");
    let nowhere = GlobalVertexId::new(Vgp::new(77), GlobalVertexId::from_bits(bob).unwrap().node());
    let find = |id: Value| {
        let text = "MATCH (a) WHERE ELEMENT_ID(a) = $id RETURN a.name";
        held.gql(text, &BTreeMap::from([("id".to_owned(), id)]))
    };
    let signed = i64::try_from(bob).unwrap();
    let float: f64 = bob.to_string().parse().unwrap();
    for same in [Value::Int64(signed), Value::Float64(float)] {
        assert_eq!(rows(&find(same).unwrap()), "Bob");
    }
    let none = [
        Value::Null,
        Value::Uint64(bob + 1000),
        Value::Uint64(nowhere.to_bits()),
        Value::Uint64(u64::from(Vgp::COUNT) << 32),
        // What a node that a query adds goes by until it has an id.
        Value::Uint64(0xFFFF << 32),
        Value::Uint64(u64::MAX),
        Value::Int64(-1),
        Value::Float64(float + 0.5),
    ];
    for id in none {
        let found = find(id.clone()).unwrap();
        assert!(found.rows().is_empty(), "{id:?}");
    }
    let text = find(Value::Text("Bob".to_owned()));
    assert!(matches!(text, Err(Failed::Broken(_))), "it is no id");
    assert_eq!(held.scans(), 0);
}

#[test]
fn an_edit_finds_the_nodes_that_are_there_by_then() {
    let (mut held, id) = known();
    let parameters = BTreeMap::from([("id".to_owned(), Value::Uint64(id("Dan")))]);
    let text = "MATCH (a) WHERE ELEMENT_ID(a) = $id SET a.age = 1 RETURN a.name";
    assert_eq!(rows(&held.edit(text, &parameters).unwrap().0), "Dan");
    let gone = "MATCH (a:Person) WHERE ELEMENT_ID(a) = $id DETACH DELETE a \
                RETURN 1 AS one NEXT MATCH (b) WHERE ELEMENT_ID(b) = $id RETURN b.name";
    assert!(held.edit(gone, &parameters).unwrap().0.rows().is_empty());
    assert!(held.edit(text, &parameters).unwrap().0.rows().is_empty());
    assert_eq!(held.scans(), 0);
}

#[test]
fn an_edit_is_headed_for_the_first_node_it_knows() {
    let (held, id) = known();
    let bob = id("Bob");
    let row = Value::Record(vec![("who".to_owned(), Value::Uint64(bob))]);
    let parameters = BTreeMap::from([
        ("bob".to_owned(), Value::Uint64(bob)),
        ("rome".to_owned(), Value::Uint64(id("Rome"))),
        ("rows".to_owned(), Value::List(vec![row, Value::Null])),
        ("ids".to_owned(), Value::List(vec![Value::Uint64(bob)])),
    ]);
    let headed = [
        "MATCH (a) WHERE ELEMENT_ID(a) = $bob SET a.age = 1",
        "MATCH (a) WHERE ELEMENT_ID(a) IN ($bob, $rome) SET a.age = 1",
        "MATCH (a) WHERE any(id IN $ids WHERE ELEMENT_ID(a) = id) SET a.age = 1",
        "MATCH (a), (b) WHERE ELEMENT_ID(a) = $bob AND ELEMENT_ID(b) = $rome \
         INSERT (a)-[:KNOWS]->(b)",
        "FOR row IN $rows MATCH (a) WHERE ELEMENT_ID(a) = row.who SET a.age = 1",
        "LET id = $bob MATCH (c:City) MATCH (a) WHERE ELEMENT_ID(a) = id SET a.age = 1",
        "RETURN $bob AS id NEXT OPTIONAL MATCH (a) WHERE ELEMENT_ID(a) = id SET a.age = 1",
        "MATCH (a) WHERE ELEMENT_ID(a) = NULL MATCH (b) WHERE ELEMENT_ID(b) = $bob DELETE b",
    ];
    let nowhere = [
        "INSERT (:Person)",
        "MATCH (a:Person) SET a.age = 1",
        "MATCH (a) WHERE any(id IN NULL WHERE ELEMENT_ID(a) = id) SET a.age = 1",
        "MATCH (a) MATCH (b) WHERE ELEMENT_ID(b) = a.age SET b.age = 1",
    ];
    let wanted = GlobalVertexId::from_bits(bob);
    let headed = headed.map(|text| (text, wanted));
    for (text, heading) in headed.into_iter().chain(nowhere.map(|text| (text, None))) {
        let edit = Edit::new(&Parsed::gql(text).unwrap(), held.catalog(), &parameters).unwrap();
        assert_eq!(edit.heading(), heading, "{text}");
    }
}
