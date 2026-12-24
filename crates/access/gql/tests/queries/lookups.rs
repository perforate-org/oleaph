//! Nodes that an index tells of.

use std::collections::BTreeMap;

use oleaph_gql::{Answer, Mark, Sharing, Value};

use crate::graph::{Failed, Held};
use crate::written::people;

/// Queries with Bob's name as `$bob`, their rows, and how many stretches of
/// indexes and how often all nodes are looked at for them.
const ANSWERS: &[(&str, &str, [usize; 2])] = &[
    ("MATCH (a:Person {name: $bob}) RETURN a.name", "Bob", [1, 0]),
    (
        "MATCH (a:Person) WHERE $bob = a.name RETURN a.name",
        "Bob",
        [1, 0],
    ),
    (
        "MATCH (a:Person) WHERE a.age >= 25 AND 36 > a.age RETURN a.name",
        "Ada; Bob",
        [1, 0],
    ),
    (
        "MATCH (a:Person) WHERE a.age > 40 AND a.age < 30 RETURN a.name",
        "",
        [0, 0],
    ),
    (
        "MATCH (a:Person) WHERE a.age = NULL RETURN a.name",
        "",
        [0, 0],
    ),
    // One of a value that only one may have is before those of another.
    (
        "MATCH (a:Person) WHERE a.age = 25 AND a.name = 'Bob' AND a.name <> 'Ada' RETURN a.name",
        "Bob",
        [1, 0],
    ),
    (
        "MATCH (a) WHERE a IS LABELED Person AND a.name = 'Bob' RETURN a.name",
        "Bob",
        [1, 0],
    ),
    (
        "MATCH (a:Admin) WHERE a IS LABELED Person AND a.name = 'Bob' RETURN a.name",
        "",
        [1, 0],
    ),
    // Whichever end is known is the first.
    (
        "MATCH (a)-[:KNOWS]->(b:Person {name: 'Cyd'}) RETURN a.name",
        "Ada; Bob",
        [1, 0],
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:LIVES]->(c) WHERE b.name = 'Cyd' \
         RETURN a.name, b.name, c.name",
        "Ada, Cyd, Oslo; Bob, Cyd, Oslo",
        [1, 0],
    ),
    (
        "FOR who IN ['Bob', $bob, 'Cyd', 'Nobody'] MATCH (a:Person) WHERE a.name = who RETURN a.name",
        "Bob; Bob; Cyd",
        [3, 0],
    ),
    (
        "FOR who IN ['Bob', $bob, 'Cyd', 'Nobody'] MATCH (a:Person {name: who}) RETURN a.name",
        "Bob; Bob; Cyd",
        [3, 0],
    ),
    (
        "MATCH (a:Person {name: 'Bob'}) OPTIONAL MATCH (b:Person) WHERE b.name = a.name \
         RETURN a.name, b.name",
        "Bob, Bob",
        [2, 0],
    ),
    // No index is of these.
    (
        "MATCH (a:Person) WHERE a.name <> 'Ada' AND a.age = 25 + 0 * a.age RETURN a.name",
        "Bob",
        [0, 1],
    ),
    (
        "MATCH (a:City) WHERE a.name = 'Rome' RETURN a.name",
        "Rome",
        [0, 1],
    ),
    (
        "MATCH (a:Person) WHERE a.name = 'Bob' OR a.age = 25 RETURN a.name",
        "Bob",
        [0, 1],
    ),
];

/// A way to ask a graph a query.
type Ask = fn(&Held, &str, &BTreeMap<String, Value>) -> Result<Answer, Failed>;

const ASKS: [Ask; 2] = [Held::gql, Held::spread];

fn indexed() -> Held {
    let (held, _) = people();
    let held = held.indexed(["Person", "age"], Sharing::Many);
    held.indexed(["Person", "name"], Sharing::One)
}

fn bob() -> BTreeMap<String, Value> {
    [("bob".to_owned(), Value::Text("Bob".to_owned()))].into()
}

#[test]
fn nodes_of_a_value_are_found_in_its_index() {
    for ask in ASKS {
        for (text, wanted, looks) in ANSWERS {
            let held = indexed().ready();
            let answer = ask(&held, text, &bob()).unwrap();
            assert_eq!(
                (names(&answer).as_str(), [held.looks(), held.scans()]),
                (*wanted, *looks),
                "{text}"
            );
        }
    }
}

#[test]
fn an_index_is_not_gone_by_where_the_graph_says_another_thing() {
    let text = "MATCH (a:Person {name: $bob}) RETURN a.name";
    let ready = indexed().ready();
    let (building, newer) = (
        indexed().catalog().mark(),
        // As many changes as make two more.
        indexed()
            .ready()
            .indexed(["City", "name"], Sharing::Many)
            .ready()
            .catalog()
            .mark(),
    );
    assert!(building < ready.catalog().mark() && ready.catalog().mark() < newer);
    for ask in ASKS {
        let looks = [Mark::default(), building, newer].map(|mark| {
            let held = indexed().ready().marked(mark);
            assert_eq!(names(&ask(&held, text, &bob()).unwrap()), "Bob");
            [held.looks(), held.scans()]
        });
        assert_eq!(looks, [[1, 1]; 3]);
        let held = indexed();
        assert_eq!(names(&ask(&held, text, &bob()).unwrap()), "Bob");
        assert_eq!([held.looks(), held.scans()], [0, 1], "it is being built");
    }
}

#[test]
fn an_edit_sees_what_it_changed_through_an_index() {
    let sees = |change: &str| {
        let mut held = indexed().ready();
        let text = format!("{change} NEXT MATCH (a:Person) WHERE a.age = 25 RETURN a.name");
        let (answer, _) = held.edit(&text, &BTreeMap::new()).unwrap();
        names(&answer)
    };
    for (change, wanted) in [
        (
            "MATCH (a:Person {name: 'Ada'}) SET a.age = 25 RETURN 1 AS one",
            "Ada; Bob",
        ),
        (
            "MATCH (a:Person {name: 'Bob'}) SET a.age = 26 RETURN 1 AS one",
            "",
        ),
        (
            "MATCH (a:Person {name: 'Bob'}) SET a.name = 'Bo' RETURN 1 AS one",
            "Bo",
        ),
        (
            "MATCH (a:Person {name: 'Bob'}) REMOVE a:Person RETURN 1 AS one",
            "",
        ),
        (
            "MATCH (a:City {name: 'Rome'}) SET a.age = 25 RETURN 1 AS one",
            "Bob",
        ),
        (
            "MATCH (a:City {name: 'Rome'}) SET a.age = 25, a:Person RETURN 1 AS one",
            "Bob; Rome",
        ),
        (
            "INSERT (:Person {name: 'New', age: 25}) RETURN 1 AS one",
            "Bob; New",
        ),
    ] {
        assert_eq!(sees(change), wanted, "{change}");
    }
}

#[test]
fn a_merge_looks_for_each_row_in_an_index() {
    for (text, wanted, looks) in [
        (
            "FOR x IN ['Ada', 'New', 'New'] MERGE (a:Person {name: x}) RETURN a.name",
            "Ada; New; New",
            [2, 0],
        ),
        (
            "MATCH (c:Person {name: 'Cyd'}) \
             MERGE (a:Person {name: 'Bob', age: 25})-[:KNOWS]->(c) RETURN a.name",
            "Bob",
            [2, 0],
        ),
        (
            "FOR x IN ['Bob', 'New'] MERGE (a:Person {name: x}) \
             ON MATCH SET a.age = 1 ON CREATE SET a.age = 2 \
             RETURN a.name",
            "Bob; New",
            [2, 0],
        ),
    ] {
        let mut held = indexed().ready();
        let (answer, _) = held.edit(text, &BTreeMap::new()).unwrap();
        assert_eq!(
            (names(&answer).as_str(), [held.looks(), held.scans()]),
            (wanted, looks),
            "{text}"
        );
    }
}

/// The names in the rows of `answer`, the rows in order.
fn names(answer: &Answer) -> String {
    crate::sought::rows(answer)
}
