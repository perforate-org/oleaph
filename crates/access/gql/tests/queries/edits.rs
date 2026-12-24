//! Queries that change the graph, whose answers are written out.

use std::collections::BTreeMap;

use oleaph_gql::{Answer, Broken, Catalog, Edit, Fault, Named, Parsed, Refused, Unfit, Value};

use crate::graph::{Failed, Held};
use crate::written::{people, shown};

/// Edits with what they answer, and a query of the graph after each with
/// what that answers.
const EDITS: &[(&str, &str, &str, &str)] = &[
    // New nodes and edges.
    (
        "INSERT (:Person {name: 'Eve', age: 20 + 2})",
        "",
        "MATCH (n:Person) WHERE n.age < 30 RETURN n.name, n.age",
        "Bob, 25; Eve, 22",
    ),
    (
        "INSERT (n:Person&Robot {name: 'Eve', model: 7}) RETURN n.name, n.model, n.age",
        "Eve, 7, -",
        "MATCH (n:Robot&Person) RETURN n.model",
        "7",
    ),
    (
        "INSERT (a:Robot {name: 'R1'})-[:MADE]->(b:Robot {name: 'R2'})<-[:MADE]-(a)",
        "",
        "MATCH (a)-[:MADE]->(b) RETURN a.name, b.name",
        "R1, R2; R1, R2",
    ),
    (
        "MATCH (a:Person) INSERT (a)-[:OWNS]->(:Robot {name: a.name || '-bot'})",
        "",
        "MATCH (a)-[:OWNS]->(b) RETURN a.name, b.name",
        "Ada, Ada-bot; Bob, Bob-bot; Cyd, Cyd-bot; Dan, Dan-bot",
    ),
    (
        "MATCH (a {name: 'Bob'}), (b {name: 'Dan'}) INSERT (a)<-[e:KNOWS]-(b) RETURN e",
        "KNOWS(Dan Bob)",
        "MATCH (a)-[:KNOWS]->(b {name: 'Bob'}) RETURN a.name",
        "Ada; Dan",
    ),
    (
        "MATCH (a:Admin) INSERT (a)-[:KNOWS]->(a) INSERT (a)-[:KNOWS]->(a) \
         MATCH (a)-[:KNOWS]->(b) RETURN b.name",
        "Ada; Ada; Bob; Cyd",
        "MATCH (a:Admin)-[:KNOWS]-(b) RETURN b.name",
        "Ada; Ada; Bob; Cyd; Cyd",
    ),
    (
        "MATCH (a:Ghost) INSERT (:Robot)",
        "",
        "MATCH (n:Robot) RETURN count(*) AS n",
        "0",
    ),
    // A property that is NULL is kept nowhere.
    (
        "INSERT (n:Robot {name: NULL, model: 1}) RETURN n.name",
        "-",
        "MATCH (n:Robot) RETURN PROPERTY_EXISTS(n, name) AS is",
        "false",
    ),
    // Other properties and labels.
    (
        "MATCH (n:Person) SET n.age = n.age + 1 RETURN n.name, n.age",
        "Ada, 32; Bob, 26; Cyd, 41; Dan, -",
        "MATCH (n:Person) RETURN n.age",
        "-; 26; 32; 41",
    ),
    (
        "MATCH (a {name: 'Ada'}), (b {name: 'Bob'}) SET a.age = b.age, b.age = a.age",
        "",
        "MATCH (n:Person) WHERE n.age < 40 RETURN n.name, n.age",
        "Ada, 25; Bob, 31",
    ),
    (
        "MATCH (n:Person) LET old = n.age SET n.age = 1 FILTER n.age = 1 RETURN old, n.age",
        "-, 1; 25, 1; 31, 1; 40, 1",
        "MATCH (n:Person) RETURN DISTINCT n.age",
        "1",
    ),
    (
        "MATCH (n:Admin) SET n = {name: 'Ida', rank: 3} RETURN n.name, n.age, n.rank",
        "Ida, -, 3",
        "MATCH (n:Admin) RETURN n.age, n.rank",
        "-, 3",
    ),
    (
        "MATCH (n:Admin) SET n.age = NULL REMOVE n.name",
        "",
        "MATCH (n:Admin) RETURN n.name, n.age",
        "-, -",
    ),
    (
        "MATCH (n {name: 'Bob'}) SET n:Admin MATCH (a:Admin) RETURN a.name",
        "Ada; Bob",
        "MATCH (n:Admin) RETURN n.name",
        "Ada; Bob",
    ),
    (
        "MATCH (n:Admin) REMOVE n:Admin RETURN n IS LABELED Admin AS is",
        "false",
        "MATCH (n:Admin) RETURN n.name",
        "",
    ),
    (
        "MATCH (n:Admin) REMOVE n:Ghost, n.ghost RETURN n.name",
        "Ada",
        "MATCH (n:Admin) RETURN n.name",
        "Ada",
    ),
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:LIVES]->(c) SET c.seen = true",
        "",
        "MATCH (c) WHERE c.seen RETURN c.name",
        "Oslo; Rome",
    ),
    // One node may be written by many rows, if they agree.
    (
        "MATCH (:Person)-[:LIVES]->(c) SET c.size = 9 RETURN c.name",
        "Oslo; Rome; Rome",
        "MATCH (c:City) RETURN c.size",
        "9; 9",
    ),
    // Less of the graph.
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) DELETE e",
        "",
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "Bob, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    (
        "MATCH (a:Admin) DETACH DELETE a",
        "",
        "MATCH (a)-[]->(b) RETURN a.name, b.name",
        "Bob, Cyd; Bob, Rome; Cyd, Dan; Cyd, Oslo",
    ),
    (
        "MATCH (a:Admin) DETACH DELETE a MATCH (n:Person) RETURN n.name",
        "Bob; Cyd; Dan",
        "MATCH (n) RETURN count(*) AS n",
        "5",
    ),
    (
        "MATCH (a)-[e]->(b {name: 'Dan'}) DELETE e, b",
        "",
        "MATCH (n:Person) RETURN n.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a)-[e:LIVES]->(c) DETACH DELETE c RETURN a.name",
        "Ada; Bob; Cyd",
        "MATCH (n) RETURN n.name",
        "Ada; Bob; Cyd; Dan",
    ),
    (
        "INSERT (a:Robot)-[:MADE]->(b:Robot) DETACH DELETE a",
        "",
        "MATCH (n:Robot) RETURN count(*) AS n",
        "1",
    ),
    // Without RETURN nothing is returned, whatever is last.
    (
        "MATCH (n:Admin) DETACH DELETE n FILTER 1 = 1",
        "",
        "MATCH (n:Admin) RETURN n.name",
        "",
    ),
    (
        "MATCH (n:Admin) SET n.age = 1 FINISH",
        "",
        "MATCH (n:Admin) RETURN n.age",
        "1",
    ),
    // One statement after another.
    (
        "INSERT (n:Robot {model: 1}) RETURN n NEXT SET n.model = n.model + 1 RETURN n.model AS m",
        "2",
        "MATCH (n:Robot) RETURN n.model",
        "2",
    ),
    (
        "MATCH (n:Person) SET n.age = 1 RETURN n.name AS who ORDER BY who DESC LIMIT 1",
        "Dan",
        "MATCH (n:Person) RETURN sum(n.age) AS sum",
        "4",
    ),
];

/// Edits that fail, and why.
const FAILING: &[(&str, &str)] = &[
    (
        "MATCH (n:Person)-[:KNOWS]->(b) SET b.age = n.age",
        "a property is set to two values at once",
    ),
    (
        "MATCH (n:Admin) SET n.age = 1, n.age = 2",
        "a property is set to two values at once",
    ),
    (
        "MATCH (n:Admin) SET n = {age: 1}, n.age = 2",
        "a property is set to two values at once",
    ),
    (
        "MATCH (a:Admin), (b:City) SET a = {age: b.name}",
        "a property is set to two values at once",
    ),
    (
        "MATCH (n:Admin) DELETE n",
        "a node that has edges is only deleted by DETACH DELETE",
    ),
    (
        "MATCH (n:Admin) DETACH DELETE n RETURN n.name",
        "it was deleted",
    ),
    ("MATCH (n:Admin) DETACH DELETE n RETURN n", "it was deleted"),
    (
        "MATCH (n:Admin) DETACH DELETE n SET n.age = 1",
        "it was deleted",
    ),
    (
        "MATCH (n:Admin) DETACH DELETE n INSERT (n)-[:KNOWS]->(:Person)",
        "it was deleted",
    ),
    (
        "MATCH (n:Admin)-[e:LIVES]->(c) DELETE e RETURN e",
        "it was deleted",
    ),
    (
        "MATCH (n:Admin)-[e:LIVES]->(c) SET e.since = 1",
        "the properties of an edge are not supported yet",
    ),
    (
        "MATCH (n:Admin)-[e:LIVES]->(c) SET e:Big",
        "an edge keeps the label it has",
    ),
    (
        "MATCH (n:Admin) LET x = n.age SET x:Big",
        "only a node or an edge has labels",
    ),
    (
        "MATCH (n:Admin) LET x = n.age SET x.big = 1",
        "only a node or a record has properties",
    ),
    (
        "MATCH (a:Admin) OPTIONAL MATCH (a)-[:GHOST]->(b) INSERT (a)-[:KNOWS]->(b)",
        "an edge wants a node at each end",
    ),
    (
        "INSERT (n:Robot) RETURN ELEMENT_ID(n) AS id",
        "a new node has no id before its query is over",
    ),
    (
        "MATCH (n:Admin) SET n.friend = [n]",
        "a property cannot keep this value",
    ),
];

/// Edits that are refused, and what for.
const REFUSED: &[(&str, &str)] = &[
    (
        "MATCH (a:Admin) INSERT (a)-[:KNOWS {since: 1}]->(a)",
        "a property of an edge",
    ),
    (
        "MATCH (a:Admin) INSERT (a)-[]->(a)",
        "a new edge without just one label",
    ),
    (
        "MATCH (a:Admin) INSERT (a)~[:KNOWS]~(a)",
        "an undirected edge",
    ),
    (
        "MATCH (a:Admin) CALL (a) { SET a.age = 1 RETURN a.age AS age } RETURN age",
        "a change within a query",
    ),
];

/// The rows of `answer` in order.
fn rows(answer: &Answer, known: &BTreeMap<u64, &str>) -> String {
    let rows = answer.rows().iter().map(|row| {
        let row: Vec<_> = row.iter().map(|value| shown(value, known)).collect();
        row.join(", ")
    });
    let mut rows: Vec<_> = rows.collect();
    rows.sort();
    rows.join("; ")
}

/// What an edit answers, and what the graph after it does, asked as a whole
/// and on two shards.
fn all(text: &str, query: &str) -> Result<[String; 3], Failed> {
    let (mut held, known) = people();
    let nothing = BTreeMap::new();
    let (answer, _changes) = held.edit(text, &nothing)?;
    let after = held.gql(query, &nothing)?;
    let spread = held.spread(query, &nothing)?;
    Ok([&answer, &after, &spread].map(|answer| rows(answer, &known)))
}

#[test]
fn edits_come_to_what_is_written() {
    let mut wrong = Vec::new();
    for (text, answer, query, after) in EDITS {
        match all(text, query) {
            Ok(found) if found == [*answer, *after, *after] => {}
            Ok(found) => wrong.push(format!(
                "{text}\n  wanted: {answer} | {after}\n  found:  {}",
                found.join(" | ")
            )),
            Err(error) => wrong.push(format!("{text}\n  failed: {error}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_edit_that_cannot_go_on_says_why() {
    let mut wrong = Vec::new();
    for (text, why) in FAILING {
        let (mut held, _known) = people();
        let said = held.edit(text, &BTreeMap::new());
        let said = said.map_or_else(|error| error.to_string(), |came| format!("{came:?}"));
        if said != *why {
            wrong.push(format!("{text}\n  wanted: {why}\n  found:  {said}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_edit_that_is_not_supported_is_refused() {
    let mut wrong = Vec::new();
    for (text, what) in REFUSED {
        let (mut held, _known) = people();
        match held.edit(text, &BTreeMap::new()) {
            Err(Failed::Unfit(Unfit::Refused(Refused::Unsupported(found)))) if found == *what => {}
            other => wrong.push(format!("{text}\n  {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_new_node_is_returned_by_the_id_it_is_given() {
    let (mut held, _known) = people();
    let text = "MATCH (a:Admin) INSERT (a)-[e:OWNS]->(n:Robot) RETURN n, e";
    let (answer, changes) = held.edit(text, &BTreeMap::new()).unwrap();
    assert_eq!(changes.added.len(), 1);
    let given = held.nodes().last().unwrap().to_bits();
    let field = |value: &Value, wanted: &str| {
        let Value::Record(fields) = value else {
            panic!("a part of the graph: {value:?}")
        };
        let found = fields.iter().find(|(name, _)| **name == *wanted);
        found.unwrap().1.clone()
    };
    let row = &answer.rows()[0];
    let ids = [field(&row[0], "id"), field(&row[1], "to")];
    assert_eq!(ids, [Value::Uint64(given), Value::Uint64(given)]);
}

#[test]
fn an_edit_names_only_what_differs() {
    for text in [
        "MATCH (n:Person) SET n.name = n.name, n:Person",
        "INSERT (a:Person)-[:KNOWS]->(b:Person) DETACH DELETE a, b",
        "MATCH (n:Admin) SET n.age = 1 SET n.age = 31",
    ] {
        let (mut held, _known) = people();
        let (_answer, changes) = held.edit(text, &BTreeMap::new()).unwrap();
        assert_eq!(changes, oleaph_gql::Changes::default(), "{text}");
    }
}

#[test]
fn an_edit_tells_the_names_that_nothing_goes_by() {
    let parsed = Parsed::of("MATCH (n:Ghost) SET n.x = 1").unwrap();
    let x = Named::Property("x".parse().unwrap());
    let catalog = Catalog::default().learn(&[x]).unwrap();
    let edit = Edit::new(&parsed, &catalog, &BTreeMap::new()).unwrap();
    assert_eq!(edit.unknown(), ["Ghost"]);
}

#[test]
fn a_text_says_whether_it_is_an_edit() {
    let is_edit = |text: &str| Parsed::of(text).unwrap().is_edit();
    assert!(is_edit("MATCH (n) SET n.x = 1 RETURN n"));
    assert!(!is_edit("MATCH (n) RETURN n"));
}

#[test]
fn a_deleted_node_is_a_fault_of_the_query() {
    let (mut held, _known): (Held, _) = people();
    let text = "MATCH (n:Admin) DETACH DELETE n RETURN n.name";
    let failed = held.edit(text, &BTreeMap::new());
    assert!(matches!(
        failed,
        Err(Failed::Broken(Broken::Fault(Fault::Gone)))
    ));
}
