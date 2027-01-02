//! Nodes that an index tells of.

mod beside;
mod cheapest;
mod contents;
mod either;
mod searched;
pub(crate) mod sought;
mod toward;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::FutureExt as _;
use oleaph_gql::{
    Answer, Broken, Carriers, Edit, End, Fault, Graph as _, Mark, Name, Parsed, Query, Room,
    Sharing, Value, fill, fill_edges, numbered_edges,
};
use oleaph_graph::Vgp;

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
    // One of several.
    (
        "MATCH (a:Person) WHERE a.name IN ('Bob', $bob, 'Cyd') RETURN a.name",
        "Bob; Cyd",
        [2, 0],
    ),
    (
        "MATCH (a:Person) WHERE a.name = 'Cyd' OR a.name = $bob RETURN a.name",
        "Bob; Cyd",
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

/// As [`ANSWERS`], of edges that some have an age or a name of.
const EDGES: &[(&str, &str, [usize; 2])] = &[
    (
        "MATCH (a)-[e:KNOWS]->(b) WHERE e.age = 2 RETURN a.name, b.name",
        "Ada, Cyd; Cyd, Ada",
        [1, 0],
    ),
    (
        "MATCH (a)<-[e:KNOWS {age: 1}]-(b) RETURN a.name, b.name",
        "Bob, Ada",
        [1, 0],
    ),
    // Either way, but a loop once.
    (
        "MATCH (a)-[e:KNOWS]-(b) WHERE e.age >= 2 RETURN a.name, b.name",
        "Ada, Cyd; Ada, Cyd; Bob, Bob; Cyd, Ada; Cyd, Ada",
        [1, 0],
    ),
    (
        "MATCH (a)-[e:KNOWS]->(a) WHERE e.age > 0 RETURN a.name",
        "Bob",
        [1, 0],
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) WHERE e.age = 2 RETURN a.name, b.name",
        "Ada, Cyd",
        [1, 0],
    ),
    (
        "MATCH (a)-[e:KNOWS]->(b) WHERE e.age IN (1, 3) RETURN a.name, b.name",
        "Ada, Bob; Bob, Bob",
        [2, 0],
    ),
    // It is in the middle of a pattern.
    (
        "MATCH (a:Person)-[:KNOWS]->(b)-[e:KNOWS]->(c)-[:LIVES]->(d) \
         WHERE e.age = 2 RETURN a.name, b.name, c.name, d.name",
        "Ada, Cyd, Ada, Rome; Bob, Cyd, Ada, Rome; Cyd, Ada, Cyd, Oslo",
        [1, 0],
    ),
    (
        "FOR x IN [1, 7, 1, NULL] MATCH (a)-[e:KNOWS]->(b) WHERE e.age = x RETURN a.name, b.name",
        "Ada, Bob; Ada, Bob",
        [2, 0],
    ),
    // One of a value that only one may have is before those of another, and
    // a node of as wide a condition before an edge.
    (
        "MATCH (a)-[e:KNOWS]->(b) WHERE e.age > 0 AND e.name = 'x' RETURN a.name, b.name",
        "Cyd, Ada",
        [1, 0],
    ),
    (
        "MATCH (a:Person)-[e:KNOWS]->(b) WHERE a.age = 25 AND e.name = 'x' RETURN a.name",
        "",
        [1, 0],
    ),
    (
        "MATCH (a:Person)-[e:KNOWS]->(b) WHERE a.age = 25 AND e.age = 3 RETURN a.name",
        "Bob",
        [1, 0],
    ),
    // No index is of these.
    (
        "MATCH (a)-[e:LIVES]->(b) WHERE e.age = 2 RETURN a.name",
        "",
        [0, 1],
    ),
    (
        "MATCH (a)-[e:KNOWS|LIVES]->(b) WHERE e.age = 1 RETURN a.name",
        "Ada",
        [0, 1],
    ),
    (
        "MATCH (a)~[e:KNOWS]~(b) WHERE e.age = 1 RETURN a.name",
        "",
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

/// People some of whose ties have an age, which an index keeps, and one a
/// name, as another does.
fn tied() -> Held {
    let mut held = indexed();
    let text = "MATCH (a:Person {name: 'Ada'})-[e:KNOWS]->(b:Person {name: 'Bob'}) SET e.age = 1 \
                NEXT MATCH (a:Person {name: 'Ada'})-[f:KNOWS]->(c:Person {name: 'Cyd'}), (c)-[g:KNOWS]->(a) \
                SET f.age = 2, g.age = 2, g.name = 'x' \
                NEXT MATCH (b:Person {name: 'Bob'}) INSERT (b)-[:KNOWS {age: 3}]->(b)";
    let _edited = held.edit(text, &BTreeMap::new()).unwrap();
    let held = held.indexed(["KNOWS", "age"], Sharing::Many);
    held.indexed(["KNOWS", "name"], Sharing::One)
}

fn bob() -> BTreeMap<String, Value> {
    [("bob".to_owned(), Value::Text("Bob".to_owned()))].into()
}

#[test]
fn a_graph_that_is_no_part_has_every_partition() {
    assert!(
        [1, 9, 77]
            .into_iter()
            .all(|vgp| indexed().has(Vgp::new(vgp)))
    );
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

//= docs/queries.md#indexes
//# An index on edges finds the edges and both of their ends
#[test]
fn edges_of_a_value_are_found_in_their_index_with_both_ends() {
    for ask in ASKS {
        for (text, wanted, looks) in EDGES {
            let held = tied().ready();
            let looked = || [held.looks(), held.scans()];
            let before = looked();
            let answer = ask(&held, text, &BTreeMap::new()).unwrap();
            let after = looked();
            assert_eq!(
                (
                    names(&answer).as_str(),
                    [after[0] - before[0], after[1] - before[1]]
                ),
                (*wanted, *looks),
                "{text}"
            );
            // Where the index is not to go by, each vertex is looked at.
            let unmarked = tied().ready().marked(Mark::default());
            let looked_for = ask(&unmarked, text, &BTreeMap::new()).unwrap();
            assert_eq!(names(&looked_for), *wanted, "without it: {text}");
        }
    }
}

#[test]
fn the_first_of_two_that_are_as_good_is_gone_from() {
    for (text, sides) in [
        // One is over 35; three are over 1.
        (
            "MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE a.age > 35 AND b.age > 1 RETURN b.name",
            3,
        ),
        // Those of an edge are read with it.
        (
            "MATCH (a:Person)-[e:KNOWS]->(b) WHERE a.age > 35 AND e.age > 1 RETURN b.name",
            3,
        ),
        // A stretch with two ends has less than one with one: it is Bob's.
        (
            "MATCH (a:Person)-[:KNOWS]->(b:Person) \
             WHERE a.age > 1 AND b.age > 20 AND b.age < 30 RETURN b.name",
            3,
        ),
    ] {
        let held = tied().ready();
        let before = held.sides();
        let _answer = held.gql(text, &BTreeMap::new()).unwrap();
        assert_eq!(held.sides() - before, sides, "{text}");
    }
}

#[test]
fn an_index_is_filled_with_an_entry_of_each_node_that_has_the_property() {
    let held = indexed();
    let catalog = held.catalog();
    for (called, many) in [("Person_age", 3), ("Person_name", 4)] {
        let (id, _index) = catalog.indexes().named(&called.parse().unwrap()).unwrap();
        let building = catalog.building(id).unwrap().unwrap();
        let filled =
            fill((&held, &Room::default()), (catalog, building), held.nodes()).now_or_never();
        let changes = filled.unwrap().unwrap();
        let entries = changes.moved.iter().flat_map(|moved| {
            let places = moved.upkeep.gained.iter();
            places.map(|place| place.entry(moved.vertex))
        });
        let entries: BTreeMap<_, _> = entries.collect();
        assert_eq!(entries.len(), many, "{called}");
        assert!(held.has_entries(&entries), "{called}");
        assert_eq!(changes.mark, catalog.mark());
    }
}

#[test]
fn an_index_is_filled_with_an_entry_of_each_edge_that_has_the_property() {
    let held = tied();
    let catalog = held.catalog();
    for (called, many) in [("KNOWS_age", 4), ("KNOWS_name", 1)] {
        let (id, index) = catalog.indexes().named(&called.parse().unwrap()).unwrap();
        let building = catalog.building(id).unwrap().unwrap();
        let filled = async {
            let edges =
                numbered_edges((&held, &Room::default()), index.carriers(), held.nodes()).await?;
            fill_edges((&held, &Room::default()), (catalog, building), &edges).await
        };
        let changes = filled.now_or_never().unwrap().unwrap();
        let entries = changes.entered.iter();
        let entries = entries.map(|(edge, place)| place.edge_entry(*edge));
        let entries: BTreeMap<_, _> = entries.collect();
        assert_eq!(entries.len(), many);
        assert!(held.has_entries(&entries), "{called}");
        assert_eq!(changes.mark, catalog.mark());
    }
}

#[test]
fn an_index_of_each_vertex_is_filled_with_edges_that_lack_the_property_too() {
    let mut held = tied();
    let label = held
        .catalog()
        .edge_label(&"KNOWS".parse().unwrap())
        .unwrap();
    let room = Room::default();
    let edges = numbered_edges((&held, &room), Carriers::Edges(label), held.nodes());
    let edges = edges.now_or_never().unwrap().unwrap();
    for text in [
        "MATCH (:Person {name: 'Ada'})-[e:KNOWS]->(:Person {name: 'Bob'}) REMOVE e.age",
        "MATCH (:Person {name: 'Bob'})-[e:KNOWS {age: 3}]->() DELETE e",
    ] {
        let _edited = held.edit(text, &BTreeMap::new()).unwrap();
    }
    let held = held.indexed_at(End::From, ["KNOWS", "age"]);
    let catalog = held.catalog();
    let named = catalog.indexes().named(&"KNOWS_age_From".parse().unwrap());
    let building = catalog.building(named.unwrap().0).unwrap().unwrap();
    let filled = fill_edges((&held, &Room::default()), (catalog, building), &edges).now_or_never();
    let changes = filled.unwrap().unwrap();
    let entries = changes.entered.iter();
    let entries = entries.map(|(edge, place)| place.edge_entry(*edge));
    let entries: BTreeMap<_, _> = entries.collect();
    assert_eq!((edges.len(), entries.len()), (4, 3), "one is gone");
    assert!(held.has_entries(&entries));
}

#[test]
fn an_edit_sees_the_edges_that_it_changed_through_an_index() {
    for (change, wanted) in [
        (
            "MATCH ()-[e:KNOWS {age: 1}]->() SET e.age = 2",
            "Ada, Bob; Ada, Cyd; Cyd, Ada",
        ),
        (
            "MATCH ()-[e:KNOWS {name: 'x'}]->() SET e.age = 1",
            "Ada, Cyd",
        ),
        ("MATCH ()-[e:KNOWS {name: 'x'}]->() DELETE e", "Ada, Cyd"),
        ("MATCH (n:Person {name: 'Cyd'}) DETACH DELETE n", ""),
        (
            "MATCH (:Person {name: 'Bob'})-[e:KNOWS]->(:Person {name: 'Cyd'}) SET e.age = 2",
            "Ada, Cyd; Bob, Cyd; Cyd, Ada",
        ),
        (
            "MATCH (n:Admin) INSERT (n)-[:KNOWS {age: 2}]->(:City {name: 'New'}), \
             (n)-[:LIVES {age: 2}]->(n)",
            "Ada, Cyd; Ada, New; Cyd, Ada",
        ),
    ] {
        let mut held = tied().ready();
        let text = format!(
            "{change} RETURN 1 AS one \
             NEXT MATCH (a)-[e:KNOWS]->(b) WHERE e.age = 2 RETURN DISTINCT a.name, b.name"
        );
        let (answer, _) = held.edit(&text, &BTreeMap::new()).unwrap();
        assert_eq!(names(&answer), wanted, "{change}");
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
            let answer = ask(&held, text, &bob());
            match answer {
                Ok(answer) => assert_eq!(names(&answer), "Bob"),
                // Who asks from afar hears at once that a vertex may have
                // something in a column.
                Err(error) => {
                    let unlaid = Failed::Broken(Broken::Fault(Fault::Unlaid));
                    assert_eq!(format!("{error:?}"), format!("{unlaid:?}"));
                    assert_eq!(mark, newer);
                }
            }
            [held.looks(), held.scans()]
        });
        assert_eq!(looks, [[1, 1]; 3]);
        let held = indexed();
        assert_eq!(names(&ask(&held, text, &bob()).unwrap()), "Bob");
        assert_eq!([held.looks(), held.scans()], [0, 1], "it is being built");
    }
}

#[test]
fn a_query_says_the_newest_mark_that_it_met() {
    let held = indexed().ready();
    let newer = held.catalog().mark();
    let text = "MATCH (a:Person) RETURN a.name";
    let query = Query::new(
        &Parsed::gql(text).unwrap(),
        held.catalog(),
        &BTreeMap::new(),
    );
    let query = query.unwrap();
    let found = query.run(&held).now_or_never().unwrap().unwrap();
    assert_eq!(found.mark(), Some(newer));
}

#[test]
fn a_query_and_an_edit_tell_which_indexes_they_look_into() {
    let held = tied().ready();
    for (text, looks) in [
        ("MATCH (a:Person)", ""),
        ("MATCH (a:Person {name: $bob})", "Person_name"),
        (
            "MATCH (a:Person {age: 25}) OPTIONAL MATCH (b:Person {name: $bob})",
            "Person_age; Person_name",
        ),
    ] {
        let told = |names: BTreeSet<&Name>| {
            let names = names.into_iter().map(ToString::to_string);
            names.collect::<Vec<_>>().join("; ")
        };
        let parsed = Parsed::gql(&format!("{text} RETURN a.name")).unwrap();
        let query = Query::new(&parsed, held.catalog(), &bob()).unwrap();
        assert_eq!(told(query.indexes()), looks, "{text}");
        let change = Parsed::gql(&format!("{text} SET a.age = 7")).unwrap();
        let edit = Edit::new(&change, held.catalog(), &bob()).unwrap();
        assert_eq!(told(edit.indexes()), looks, "{text}");
    }
}

#[test]
fn an_edit_sees_what_it_changed_through_an_index() {
    let sees = |change: &str| {
        let mut held = indexed().ready();
        let text = format!("{change} NEXT MATCH (a:Person) WHERE a.age = 25 RETURN a.name");
        let mark = held.catalog().mark();
        let (answer, changes) = held.edit(&text, &BTreeMap::new()).unwrap();
        assert_eq!(changes.mark, mark, "it says which indexes it knows");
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
            // For Cyd, and for Bob: whether an edge leads from one to the other.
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
    sought::rows(answer)
}
