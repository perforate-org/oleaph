//! Queries that change the graph, whose answers are written out.

use std::collections::BTreeMap;

use lara_graph::EdgeLabel;
use oleaph_gql::{
    Answer, Broken, Catalog, Edit, Fault, Named, Outline, Parsed, Refused, Sharing, Unfit, Value,
};
use oleaph_graph::{
    AnyProperty, Change, EdgeValue, EdgesBetween, Ends, PropertyOf, PropertyValue, Refusal,
};

use crate::graph::{Failed, Held};
use crate::lookups::sought;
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
    // Which node it is can be told before what its id will be.
    (
        "INSERT (n:Robot) RETURN ELEMENT_ID(n) = 1 AS one, ELEMENT_ID(n) = ELEMENT_ID(n) AS own",
        "false, true",
        "MATCH (n:Robot) RETURN COUNT(*)",
        "1",
    ),
    (
        "INSERT (n:Robot {model: 7}) RETURN n.model ORDER BY ELEMENT_ID(n)",
        "7",
        "MATCH (n:Robot) RETURN COUNT(*)",
        "1",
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
    // Several nodes that become one.
    (
        "MATCH (a:Admin), (b {name: 'Bob'}) CALL merge_nodes(a, b) RETURN a.name, a.age",
        "Ada, 31",
        "MATCH (a:Person)-[e]->(b) RETURN e",
        "KNOWS(Ada Cyd); KNOWS(Ada Cyd); KNOWS(Cyd Ada); KNOWS(Cyd Dan); LIVES(Ada Rome); \
         LIVES(Ada Rome); LIVES(Cyd Oslo)",
    ),
    (
        "INSERT (a:Robot {name: 'R1'})-[:MADE {on: 1}]->(b:Tool {name: 'R2', model: 7}), \
         (b)-[:MADE {on: 2}]->(b), (b)-[:MADE {on: 3}]->(a), (b)-[:OWNS {on: 4}]->(:Tool {name: 'T'}) \
         CALL merge_nodes(a, b)",
        "",
        "MATCH (a:Robot&Tool)-[e]->(b) RETURN a.name, a.model, b.name, e.on",
        "R1, 7, R1, 2; R1, 7, T, 4",
    ),
    // Whichever pair comes first, one is left of all that are alike.
    (
        "INSERT (:Tool {no: 1, a: 1}), (:Tool {no: 2, b: 2}), (:Tool {no: 3, a: 3, b: 3, c: 3}) \
         MATCH (n:Tool), (m:Tool) WHERE n.no < m.no CALL merge_nodes(n, m)",
        "",
        "MATCH (n:Tool) RETURN n.no, n.a, n.c",
        "1, 1, 3",
    ),
    (
        "INSERT (:Tool {no: 1}), (:Tool {no: 2, b: 2}), (:Tool {no: 3, b: 3}) \
         MATCH (n:Tool {no: 1}), (m:Tool) CALL merge_nodes(n, m) SET n.b = 4",
        "",
        "MATCH (n:Tool) RETURN n.no, n.b",
        "1, 4",
    ),
    (
        "MATCH (a:Admin) OPTIONAL MATCH (a)-[:OWNS]->(b) CALL merge_nodes(a, b) \
         CALL merge_nodes(a, a) CALL merge_nodes(b, a) RETURN a.name",
        "Ada",
        "MATCH (n:Admin) RETURN n.name",
        "Ada",
    ),
    // An edge that closes no cycle.
    (
        "MATCH (a:Admin), (b {name: 'Dan'}) OPTIONAL MATCH p = ANY SHORTEST (b)-[:KNOWS]->*(a) \
         CALL refuse_cycle(p) INSERT (a)-[:KNOWS]->(b)",
        "",
        "MATCH (a:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd; Dan",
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
    // Properties of edges.
    (
        "MATCH (a:Admin), (b {name: 'Dan'}) INSERT (a)-[e:KNOWS {since: a.age + 1}]->(b) \
         RETURN e, e.since",
        "KNOWS(Ada Dan){since: 32}, 32",
        "MATCH (a)-[e:KNOWS]->(b {name: 'Dan'}) RETURN a.name, e.since, e",
        "Ada, 32, KNOWS(Ada Dan){since: 32}; Cyd, -, KNOWS(Cyd Dan)",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) SET e.since = b.age RETURN e.since",
        "25; 40",
        "MATCH (b)<-[e:KNOWS]-(a) WHERE e.since > 0 RETURN b.name, a.name, e.since",
        "Bob, Ada, 25; Cyd, Ada, 40",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) SET e.since = 1 MATCH (a)-[e2:KNOWS {since: 1}]->(c) \
         RETURN b.name, c.name",
        "Bob, Bob; Bob, Cyd; Cyd, Bob; Cyd, Cyd",
        "MATCH (a:Admin)-[e]-(b) RETURN b.name, e.since",
        "Bob, 1; Cyd, -; Cyd, 1; Rome, -",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b {name: 'Bob'}) INSERT (a)-[f:KNOWS]->(b) \
         SET f.x = 1, f.y = 2 REMOVE f.x SET e.x = NULL",
        "",
        "MATCH (a:Admin)-[e:KNOWS]->(b {name: 'Bob'}) RETURN e",
        "KNOWS(Ada Bob); KNOWS(Ada Bob){y: 2}",
    ),
    (
        "INSERT (a:Robot)-[:MADE {at: 1}]->(a), (a)-[:MADE {at: 2}]->(a), (a)-[:MADE]->(a)",
        "",
        "MATCH (a:Robot)-[e]-(b) RETURN e.at",
        "-; 1; 2",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) INSERT (b)-[:KNOWS {n: 7}]->(:Robot {name: 'R'})",
        "",
        "MATCH p = (a:Admin)-[:KNOWS]->{2}(r:Robot) RETURN p",
        "{nodes: [(Ada) (Bob) (R)], edges: [KNOWS(Ada Bob) KNOWS(Bob R){n: 7}]}; \
         {nodes: [(Ada) (Cyd) (R)], edges: [KNOWS(Ada Cyd) KNOWS(Cyd R){n: 7}]}",
    ),
    // Patterns that are matched, or made.
    (
        "MERGE (n:Person {name: 'Ada'}) RETURN n.age",
        "31",
        "MATCH (n:Person) RETURN count(*) AS n",
        "4",
    ),
    (
        "MERGE (n:Robot {name: 'R1', model: 1 + 1}) RETURN n.name, n.model",
        "R1, 2",
        "MATCH (n:Robot) RETURN n.name, n.model",
        "R1, 2",
    ),
    (
        "MERGE (n:Person) ON MATCH SET n.age = 1 ON CREATE SET n.age = 2 RETURN n.name, n.age",
        "Ada, 1; Bob, 1; Cyd, 1; Dan, 1",
        "MATCH (n:Person) WHERE n.age = 1 RETURN count(*) AS n",
        "4",
    ),
    (
        "FOR x IN ['Ada', 'Eve', 'Eve', 'Flo'] MERGE (n:Person {name: x}) \
         ON MATCH SET n.old = true ON CREATE SET n.age = 1, n:Admin RETURN n.name, n.age, n.old",
        "Ada, 31, true; Eve, 1, -; Eve, 1, -; Flo, 1, -",
        "MATCH (n:Admin) RETURN n.name, n.age",
        "Ada, 31; Eve, 1; Flo, 1",
    ),
    (
        "MERGE (n:Robot {model: 1}) MERGE (m:Robot {model: 1}) SET m.seen = true RETURN n.seen",
        "true",
        "MATCH (n:Robot) RETURN count(*) AS n",
        "1",
    ),
    (
        "MATCH (a:Person)-[:LIVES]->(c) MERGE (c)-[e:HOLDS]->(b:Home {city: c.name}) \
         RETURN a.name, b.city",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
        "MATCH (c)-[:HOLDS]->(b:Home) RETURN c.name, b.city",
        "Oslo, Oslo; Rome, Rome",
    ),
    (
        "MATCH (a:Person), (b {name: 'Cyd'}) MERGE (a)-[e:KNOWS]->(b) \
         ON CREATE SET e.new = true, a.met = b.name RETURN a.name, e.new, a.met",
        "Ada, -, -; Bob, -, -; Cyd, true, Cyd; Dan, true, Cyd",
        "MATCH (a)-[e:KNOWS]->(b {name: 'Cyd'}) RETURN a.name, e.new",
        "Ada, -; Bob, -; Cyd, true; Dan, true",
    ),
    (
        "MATCH (a:Admin), (b {name: 'Bob'}) MERGE (b)<-[e:KNOWS {since: 1}]-(a) RETURN e",
        "KNOWS(Ada Bob){since: 1}",
        "MATCH (a:Admin)-[e:KNOWS]->(b {name: 'Bob'}) RETURN e.since",
        "-; 1",
    ),
    (
        "MERGE (:Robot {model: 1})-[:MADE]->(:Robot {model: 2})<-[:MADE]-(:Robot {model: 3}) \
         MERGE (a:Robot {model: 1})-[:MADE]->(b) RETURN b.model",
        "2",
        "MATCH (a:Robot)-[:MADE]->(b:Robot) RETURN a.model, b.model",
        "1, 2; 3, 2",
    ),
    (
        "MATCH (a:Person)-[:LIVES]->(c) MERGE (a) RETURN a.name",
        "Ada; Bob; Cyd",
        "MATCH (n) RETURN count(*) AS n",
        "6",
    ),
    (
        "MATCH (n:Ghost) MERGE (m:Robot)",
        "",
        "MATCH (n:Robot) RETURN count(*) AS n",
        "0",
    ),
    (
        "MATCH (n:Admin) SET n += {age: NULL, rank: 3} RETURN n.name, n.age, n.rank",
        "Ada, -, 3",
        "MATCH (n:Admin) RETURN n.name, n.age, n.rank",
        "Ada, -, 3",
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
    (
        "INSERT (n:Robot {model: 1}) LET id = ELEMENT_ID(n) \
         RETURN id IS NULL AS no, CARDINALITY(COLLECT_LIST(id)) AS ids",
        "false, 1",
        "MATCH (n:Robot) RETURN n.model",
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
    // In Cypher.
    (
        "CYPHER CREATE (n:Robot {name: 'R1'})-[:MADE]->(m:Robot {name: 'R2'}) RETURN m.name",
        "R2",
        "MATCH (a)-[:MADE]->(b) RETURN a.name, b.name",
        "R1, R2",
    ),
    (
        "CYPHER CREATE p = (:Robot {name: 'R1'})-[:MADE]->(:Robot {name: 'R2'}) RETURN length(p), [n IN nodes(p) | n.name]",
        "1, [R1 R2]",
        "MATCH (n:Robot) RETURN COUNT(*)",
        "2",
    ),
    (
        "CYPHER MATCH (a:Person {name: 'Ada'}) WITH a AS b MERGE (b)-[:OWNS]->(c:Robot {name: 'R'}) RETURN c.name",
        "R",
        "MATCH (n:Person)-[:OWNS]->(c) RETURN n.name",
        "Ada",
    ),
    (
        "CYPHER MERGE (n:Person {name: 'Bob'}) ON MATCH SET n.age = n.age + 1 ON CREATE SET n.age = 0 RETURN n.age",
        "26",
        "MATCH (n:Person) RETURN COUNT(*)",
        "4",
    ),
    (
        "CYPHER UNWIND ['Eve', 'Bob', 'Eve'] AS name MERGE (n:Person {name: name}) RETURN n.name",
        "Bob; Eve; Eve",
        "MATCH (n:Person) RETURN COUNT(*)",
        "5",
    ),
    (
        "CYPHER MATCH (n:Admin) SET n += {age: 32, rank: 1}, n:Robot RETURN n.name, labels(n)",
        "Ada, [Person Admin Robot]",
        "MATCH (n:Robot) RETURN n.name, n.age, n.rank",
        "Ada, 32, 1",
    ),
    (
        "CYPHER MATCH (n:Admin), (b {name: 'Bob'}) SET n = properties(b)",
        "",
        "MATCH (n:Person) RETURN n.name, n.age",
        "Bob, 25; Bob, 25; Cyd, 40; Dan, -",
    ),
    (
        "CYPHER MATCH (n:Admin) REMOVE n.age, n:Admin",
        "",
        "MATCH (n {name: 'Ada'}) RETURN n.age, LABELS(n)",
        "-, [Person]",
    ),
    (
        "CYPHER MATCH (:Person)-[r:LIVES]->(c) WITH collect(r) AS all DELETE all[0]",
        "",
        "MATCH ()-[r:LIVES]->() RETURN COUNT(*)",
        "2",
    ),
    (
        "CYPHER MATCH (n:City) DETACH DELETE n",
        "",
        "MATCH ()-[r]->() RETURN COUNT(*)",
        "5",
    ),
    (
        "CYPHER CREATE (n:Robot {model: 1}) WITH n.model AS model CREATE (:Tool {model: model + 1})",
        "",
        "MATCH (n:Tool|Robot) RETURN n.model",
        "1; 2",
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
        "MATCH (a:Admin)-[:KNOWS]->(b) CALL merge_nodes(a, b) RETURN b.name",
        "it was deleted",
    ),
    (
        "MATCH (a:Admin)-[e:KNOWS]->(b) CALL merge_nodes(a, b) RETURN e",
        "it was deleted",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) DETACH DELETE b CALL merge_nodes(a, b)",
        "it was deleted",
    ),
    (
        "MATCH (a:Admin), (b {name: 'Cyd'}) OPTIONAL MATCH p = ANY SHORTEST (b)-[:KNOWS]->*(a) \
         CALL refuse_cycle(p) INSERT (a)-[:KNOWS]->(b)",
        "the edge would close a cycle",
    ),
    (
        "MATCH (a:Person), (b:Person) CALL merge_nodes(a, b)",
        "merge_nodes keeps no node of a group that become one",
    ),
    (
        "MATCH (a:Person), (b:City {name: 'Oslo'}) CALL merge_nodes(a, b)",
        "merge_nodes keeps two nodes of a group that become one",
    ),
    (
        "MATCH (a)-[e:LIVES]->(b) CALL merge_nodes(a, e)",
        "merge_nodes wants two nodes",
    ),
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
        "INSERT (n:Robot) RETURN ELEMENT_ID(n) + 1 AS id",
        "a new node has no id before its query is over",
    ),
    (
        "INSERT (n:Robot) RETURN MIN(ELEMENT_ID(n)) AS id",
        "a new node has no id before its query is over",
    ),
    (
        "MATCH (n:Person) MERGE (m:Robot {model: n.age})",
        "MERGE of a property that is NULL would match nothing",
    ),
    (
        "MATCH (a:Admin) OPTIONAL MATCH (a)-[:GHOST]->(b) MERGE (a)-[:KNOWS]->(b)",
        "an edge wants a node at each end",
    ),
    (
        "FOR x IN [1, 2] MERGE (n:Robot {model: 1}) ON CREATE SET n.age = x",
        "a property is set to two values at once",
    ),
    (
        "FOR x IN ['Ada', 'Eve'] MATCH (a:Admin) MERGE (n:Person {name: x}) \
         ON MATCH SET a.age = 1 ON CREATE SET a.age = 2",
        "a property is set to two values at once",
    ),
    (
        "MATCH (n:Admin) SET n.friend = [n]",
        "a property cannot keep this value",
    ),
];

/// Edits that are refused, and what for.
const REFUSED: &[(&str, &str)] = &[
    (
        "MATCH (a:Admin) INSERT (a)-[]->(a)",
        "a new edge without just one label",
    ),
    (
        "MATCH (a:Admin) INSERT (a)~[:KNOWS]~(a)",
        "an undirected edge",
    ),
    (
        "MATCH (a:Admin) MERGE (a)~[:KNOWS]~(a)",
        "an undirected edge",
    ),
    (
        "MATCH (a:Admin) MERGE (a)-[e]->(b)",
        "a new edge without just one label",
    ),
    (
        "MATCH (a:Admin) CALL (a) { MERGE (b:Robot) RETURN b } RETURN b",
        "a change within a query",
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

/// A map may be given by whoever asks, and have names that nothing went by before.
#[test]
fn what_is_written_may_be_a_map_that_is_given() {
    let record = |fields: &[(&str, Value)]| {
        let fields = fields.iter().cloned();
        Value::Record(
            fields
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        )
    };
    let word = |word: &str| Value::Text(word.to_owned());
    let eve = record(&[("name", word("Eve")), ("rank", Value::Int64(1))]);
    let fay = record(&[("name", word("Fay")), ("pet", word("Cat"))]);
    let given = BTreeMap::from([
        ("one".to_owned(), eve.clone()),
        ("all".to_owned(), Value::List(vec![eve, fay])),
        (
            "ada".to_owned(),
            record(&[("age", Value::Null), ("rank", Value::Int64(3))]),
        ),
    ]);
    let whole = "MATCH (n:Person|Robot) WHERE n.name IN ['Ada', 'Eve', 'Fay'] \
                 RETURN n.name, n.age, n.rank, n.pet";
    let ada = "Ada, 31, -, -";
    for (text, query, after) in [
        (
            "CYPHER CREATE (:Robot $one)",
            whole,
            "Ada, 31, -, -; Eve, -, 1, -",
        ),
        (
            "CYPHER UNWIND $all AS row CREATE (n:Robot) SET n = row",
            whole,
            "Ada, 31, -, -; Eve, -, 1, -; Fay, -, -, Cat",
        ),
        (
            "CYPHER UNWIND $all AS row CREATE (n:Robot {name: 'X'}) SET n += {pet: row.name}",
            "MATCH (n:Robot) RETURN n.name, n.pet",
            "X, Eve; X, Fay",
        ),
        (
            "CYPHER UNWIND $all AS row MERGE (n:Robot {name: row.name}) SET n += row",
            whole,
            "Ada, 31, -, -; Eve, -, 1, -; Fay, -, -, Cat",
        ),
        ("MATCH (n:Admin) SET n += $ada", whole, "Ada, -, 3, -"),
        (
            "CYPHER MATCH (n:Admin) SET n = $ada",
            "MATCH (n:Admin) RETURN n.name, n.age, n.rank",
            "-, -, 3",
        ),
        (
            "CYPHER MATCH (a:Admin)-[r:LIVES]->(c) CREATE (a)-[k:KNOWS $one]->(c)",
            "MATCH (:Admin)-[k:KNOWS]->(:City) RETURN k.name, k.rank",
            "Eve, 1",
        ),
        (
            "CYPHER UNWIND $all AS row MATCH (n:Admin) SET n += {}",
            whole,
            ada,
        ),
    ] {
        let (mut held, known) = people();
        if let Err(error) = held.edit(text, &given) {
            panic!("{text}: {error}");
        }
        let found = held.gql(query, &BTreeMap::new());
        let found = found.map_or_else(|error| error.to_string(), |found| rows(&found, &known));
        assert_eq!(found, after, "{text}");
    }
    for (text, why) in [
        (
            "CYPHER UNWIND [1] AS row MATCH (n:Admin) SET n += row",
            "only a node or a record has properties",
        ),
        (
            "CYPHER UNWIND $all AS row MATCH (n:Admin) SET n += row",
            "a property is set to two values at once",
        ),
        (
            "MATCH (n:Admin) SET n += 1",
            "only a node or a record has properties",
        ),
        (
            "MATCH (n:Admin) SET n += text_snippet(n.name, 'a')",
            "no property goes by the name text that a map has: say it in the query",
        ),
    ] {
        let (mut held, _known) = people();
        let said = held.edit(text, &given).map_err(|error| error.to_string());
        assert_eq!(said.err().as_deref(), Some(why), "{text}");
    }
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
fn edits_at_once_each_see_those_before() {
    let (mut held, known) = people();
    let answers = held.edits(&[
        "INSERT (n:Robot {model: 1}) RETURN n.model",
        "MATCH (n:Robot) RETURN n, n.model",
        "MATCH (n:Robot) SET n.model = 2",
        "MATCH (n:Robot) RETURN n.model",
        "MATCH (n:Robot) DELETE n",
        "MATCH (n:Robot) RETURN n.model",
    ]);
    let answers = answers.unwrap();
    let Value::Record(robot) = &answers[1].rows()[0][0] else {
        panic!("a node: {answers:?}")
    };
    let model = ("model".to_owned(), Value::Int64(1));
    assert_eq!(robot[2].1, Value::Record(vec![model]), "as it was then");
    assert_eq!(robot[0].1, Value::Null, "it is nowhere now");
    let last = answers.iter().skip(2).map(|answer| rows(answer, &known));
    assert_eq!(last.collect::<Vec<_>>(), ["", "2", "", ""]);
}

#[test]
fn edits_at_once_are_all_made_or_none() {
    let (mut held, _known) = people();
    let failed = held.edits(&[
        "MATCH (n:Person) DETACH DELETE n",
        "MATCH (c:City) SET c.name = c",
    ]);
    assert!(matches!(failed, Err(Failed::Broken(Broken::Fault(_)))));
    let left = held.gql("MATCH (n:Person) RETURN n", &BTreeMap::new());
    assert_eq!(left.unwrap().rows().len(), 4);
}

#[test]
fn a_text_may_be_a_whole_transaction() {
    let is = |text: &str| Parsed::gql(text).map(|parsed| parsed.is_edit());
    for (text, is_edit) in [
        ("START TRANSACTION INSERT (:Robot) COMMIT", true),
        ("MATCH (a), (b) CALL merge_nodes(a, b)", true),
        (
            "MATCH (a), (b) CALL uuidv7() YIELD value RETURN value",
            false,
        ),
        ("START TRANSACTION READ WRITE INSERT (:Robot) COMMIT", true),
        (
            "START TRANSACTION READ ONLY MATCH (n) RETURN n COMMIT",
            false,
        ),
    ] {
        assert_eq!(is(text).unwrap(), is_edit, "{text}");
    }
    for text in [
        "START TRANSACTION READ ONLY INSERT (:Robot) COMMIT",
        "START TRANSACTION READ ONLY MATCH (a), (b) CALL merge_nodes(a, b) COMMIT",
        "START TRANSACTION INSERT (:Robot) ROLLBACK",
        "START TRANSACTION INSERT (:Robot)",
        "COMMIT",
    ] {
        let refused = is(text);
        assert!(
            matches!(refused, Err(Unfit::Refused(_))),
            "{text}: {refused:?}"
        );
    }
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
fn an_edit_reads_the_labels_of_a_node_only_to_write_them() {
    for (text, fetched) in [
        // What each of the four people kept.
        ("MATCH (n:Person) SET n.age = 1", 4),
        ("MATCH (n:Person) SET n:Admin", 4),
        ("MATCH (n:Person) SET n:Admin, n.age = 1", 8),
    ] {
        let (mut held, _known) = people();
        let _edited = held.edit(text, &BTreeMap::new()).unwrap();
        assert_eq!(held.fetched(), fetched, "{text}");
    }
}

/// People, whose ages an index keeps and whose names another, each for one.
fn indexed() -> Held {
    let (held, _known) = people();
    let held = held.indexed(["Person", "age"], Sharing::Many);
    held.indexed(["Person", "name"], Sharing::One).ready()
}

#[test]
fn an_edit_keeps_the_entries_of_the_nodes_it_changes() {
    let changes: [(&[&str], isize); 11] = [
        (&["INSERT (:Person {name: 'Eve', age: 1})"], 2),
        (&["INSERT (:Admin {name: 'Eve', age: 1})"], 0),
        (&["INSERT (n:Person {name: 'Eve'}) DELETE n"], 0),
        // One of them had none.
        (&["MATCH (n:Person) SET n.age = 1"], 1),
        (&["MATCH (n:Admin) SET n.name = 'Eve'"], 0),
        (&["MATCH (n:Admin) REMOVE n.age"], -1),
        (&["MATCH (n:Admin) REMOVE n:Person"], -2),
        (&["MATCH (n:Admin) REMOVE n:Person SET n:Person"], 0),
        (&["MATCH (n:Admin) DETACH DELETE n"], -2),
        (
            &[
                "MATCH (n:Admin) SET n.age = 1",
                "MATCH (n:Admin) DETACH DELETE n",
            ],
            -2,
        ),
        // Two that give each other their names.
        (
            &["MATCH (a:Person {name: 'Ada'}), (b:Person {name: 'Bob'}) \
               SET a.name = b.name, b.name = a.name"],
            0,
        ),
    ];
    for (texts, gained) in changes {
        let mut held = indexed();
        let before = held.entries();
        let _edited = held.edits(texts).unwrap();
        assert!(held.is_indexed_right(), "{texts:?}");
        let wanted = before.checked_add_signed(gained);
        assert_eq!(Some(held.entries()), wanted, "{texts:?}");
    }
}

//= docs/queries.md#indexes
//# An infinite number, and a value without an order, such as NaN, cannot be
//# written to an indexed property.
#[test]
fn a_value_that_has_no_place_in_an_index_is_not_kept() {
    let twice = "INSERT (:Person {name: 'x'}), (:Person {name: 'x'})";
    let failed = indexed().edit(twice, &BTreeMap::new()).unwrap_err();
    assert!(
        matches!(failed, Failed::Broken(Broken::Fault(Fault::Taken(Some(_))))),
        "{failed}"
    );
    for odd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let given = BTreeMap::from([("odd".to_owned(), Value::Float64(odd))]);
        let unplaced = indexed().edit("INSERT (:Person {age: $odd})", &given);
        let unplaced = unplaced.unwrap_err();
        assert!(
            matches!(unplaced, Failed::Broken(Broken::Fault(Fault::Unordered))),
            "{odd}: {unplaced}"
        );
    }
}

#[test]
fn an_edit_tells_the_names_that_nothing_goes_by() {
    let parsed = Parsed::gql("MATCH (n:Ghost) SET n.x = 1").unwrap();
    let x = Named::Property("x".parse().unwrap());
    let catalog = Catalog::default().learn(&[x]).unwrap();
    let edit = Edit::new(&parsed, &catalog, &BTreeMap::new()).unwrap();
    assert_eq!(edit.unknown(), ["Ghost"]);
}

#[test]
fn a_text_says_whether_it_is_an_edit() {
    let is_edit = |text: &str| Parsed::gql(text).unwrap().is_edit();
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

/// Edits one after another of edges that have properties by then.
#[test]
fn edges_that_have_properties_are_edited() {
    let (mut held, known) = people();
    let nothing = BTreeMap::new();
    let begin = "MATCH (a:Admin)-[e:KNOWS]->(b) SET e.since = b.age, e.kind = 'old'";
    let seen = "MATCH (a:Admin)-[e:KNOWS]->(b) RETURN e.since, e.kind";
    for (text, wanted, records) in [
        (begin, "25, old; 40, old", 2),
        (begin, "25, old; 40, old", 2),
        (
            "MATCH (a)-[e:KNOWS {since: 25}]->(b) SET e.since = e.since + 1",
            "26, old; 40, old",
            2,
        ),
        (
            "MATCH (a)-[e {since: 26}]->(b) SET e = {kind: 'new'}",
            "-, new; 40, old",
            2,
        ),
        // One without properties any more is like one that never had any, and
        // keeps nothing.
        (
            "MATCH (a)-[e:KNOWS {kind: 'new'}]->(b) REMOVE e.kind",
            "-, -; 40, old",
            1,
        ),
        (
            "MATCH (a:Admin)-[e:KNOWS]->(b) FILTER e.kind IS NULL DELETE e",
            "40, old",
            1,
        ),
        ("MATCH (b)<-[e {kind: 'old'}]-(a) DETACH DELETE b", "", 0),
    ] {
        let (_answer, _changes) = held.edit(text, &nothing).unwrap();
        for answer in [held.gql(seen, &nothing), held.spread(seen, &nothing)] {
            assert_eq!(rows(&answer.unwrap(), &known), wanted, "{text}");
        }
        assert_eq!(held.revisions(), records, "{text}");
    }
}

/// What no query sees goes along with what it does see, however a shard is told
/// of it: what edges carry under labels that a program numbered, and its
/// properties of nodes.
#[test]
fn what_only_a_program_knows_of_goes_along() {
    let (mut held, _known) = people();
    let [ada, bob, cyd, dan] = held.nodes()[..4] else {
        panic!("there are four people")
    };
    let sent = EdgeLabel::new(3);
    let days = |days: u32| EdgeValue::of(&days).unwrap();
    for (from, to, value) in [
        (bob, dan, 9),
        (bob, dan, 5),
        (bob, dan, 5),
        (dan, bob, 7),
        (cyd, bob, 3),
        (cyd, cyd, 1),
        (ada, dan, 4),
    ] {
        let (ends, value) = (Ends::new(from, sent, to), days(value));
        held.number(&Change::AddEdgeWithValue { ends, value });
    }
    let [size, height] = [1, 2].map(AnyProperty::new);
    for (vertex, property, value) in [
        (ada, size, 1),
        (bob, size, 2),
        (bob, height, 3),
        (cyd, height, 4),
    ] {
        let value = PropertyValue::of(&value).unwrap();
        held.number(&Change::SetProperty {
            vertex,
            property,
            value,
        });
    }

    let nothing = BTreeMap::new();
    let one = "MATCH (a:Admin), (b {name: 'Bob'}) CALL merge_nodes(a, b)";
    let changes = held.clone().edit(one, &nothing).unwrap().1;
    let told = held.told(&Outline::merging([ada, bob])).unwrap();
    assert_eq!(
        told, changes,
        "one after the other is all that is to be told"
    );

    // The second of them moves what the first one moved, and has not told the
    // graph of yet; and one that is new gets what is moved to it.
    for text in [
        "MATCH (a:Admin), (b {name: 'Bob'}), (c {name: 'Cyd'}) \
         CALL merge_nodes(b, c) CALL merge_nodes(a, b)",
        "MATCH (a:Admin) INSERT (n:Robot) CALL merge_nodes(n, a)",
    ] {
        let (_answer, _changes) = held.edit(text, &nothing).unwrap();
        let robots = held.gql("MATCH (n:Admin) RETURN ELEMENT_ID(n)", &nothing);
        let [Value::Uint64(keep)] = robots.unwrap().rows()[0][..] else {
            panic!("{text}: it has an id")
        };
        let keep = held.nodes().iter().find(|node| node.to_bits() == keep);
        let keep = *keep.unwrap();
        let carried = |from, to| {
            let between = held.numbered(EdgesBetween::new(Ends::new(from, sent, to)));
            between.into_iter().flatten().collect::<Vec<_>>()
        };
        assert_eq!(carried(keep, dan), [4, 5, 5, 9].map(days), "{text}");
        assert_eq!(carried(dan, keep), [days(7)], "{text}");
        assert_eq!(carried(keep, keep), [days(1)], "{text}");
        let value = |property| held.numbered(PropertyOf::new(keep, property));
        assert_eq!(value(size), PropertyValue::of(&1).ok(), "{text}");
        assert_eq!(value(height), PropertyValue::of(&3).ok(), "{text}");
    }
}

/// Each of two alike edges carries what is its own, whichever of them goes along
/// first.
#[test]
fn an_edge_goes_along_before_its_node_does() {
    let (mut held, _known) = people();
    let [ada, bob, _, dan] = held.nodes()[..4] else {
        panic!("there are four people")
    };
    let sent = EdgeLabel::new(3);
    held.call(3, &Named::EdgeLabel("SENT".parse().unwrap()));
    let days = |days: u32| EdgeValue::of(&days).unwrap();
    for value in [9, 5].map(days) {
        let ends = Ends::new(bob, sent, dan);
        held.number(&Change::AddEdgeWithValue { ends, value });
    }
    let one = "MATCH (a:Admin), (b {name: 'Bob'})-[e:SENT]->() LIMIT 1 CALL merge_nodes(a, b, e)";
    let all = format!("{one} CALL merge_nodes(a, b)");
    let apart = [(ada, vec![5]), (bob, vec![9])];
    for (text, left) in [(one, &apart[..]), (&all, &[(ada, vec![5, 9])])] {
        let mut held = held.clone();
        let (_answer, _changes) = held.edit(text, &BTreeMap::new()).unwrap();
        for (from, carried) in left {
            let between = held.numbered(EdgesBetween::new(Ends::new(*from, sent, dan)));
            let wanted: Vec<_> = carried.iter().copied().map(days).collect();
            let found: Vec<_> = between.into_iter().flatten().collect();
            assert_eq!(found, wanted, "{text}");
        }
    }
}

/// A property that a program numbered is all that is told of its node.
#[test]
fn a_property_goes_along_to_a_node_that_is_there() {
    let (mut held, _known) = people();
    let nothing = BTreeMap::new();
    let two = held.edit("INSERT (:Robot), (:Robot)", &nothing).unwrap().1;
    assert_eq!(two.added.len(), 2);
    let [.., keep, other] = held.nodes()[..] else {
        panic!("there are two robots")
    };
    held.number(&Change::SetProperty {
        vertex: other,
        property: AnyProperty::new(1),
        value: PropertyValue::of(&1).unwrap(),
    });
    let merged = Outline::merging([keep, other]);
    let changes = held.told(&merged).unwrap();
    let outline = Outline::of(&changes);
    assert_eq!(held.told(&outline).unwrap(), changes);
    held.number(&Change::RemoveNode(keep));
    let told = held.told(&outline);
    assert!(matches!(told, Err(Broken::Fault(Fault::Gone))));
}

/// The first properties of an edge make it another, whose old one goes with
/// those deleted, on either side of it.
#[test]
fn an_edge_is_deleted_as_another_gets_its_first_properties() {
    let nothing = BTreeMap::new();
    for (kept, gone) in [(25, 40), (40, 25)] {
        let (mut held, known) = people();
        let text = format!(
            "MATCH (a:Admin)-[e:KNOWS]->({{age: {kept}}}), (a)-[f:KNOWS]->({{age: {gone}}})
             SET e.since = 1 DELETE f"
        );
        let (_answer, changes) = held.edit(&text, &nothing).unwrap();
        assert_eq!(changes.unlinked.len(), 2, "{text}");
        let seen = "MATCH (:Admin)-[e:KNOWS]->(b) RETURN b.age, e.since";
        let answer = held.gql(seen, &nothing).unwrap();
        assert_eq!(rows(&answer, &known), format!("{kept}, 1"), "{text}");
    }
}

#[test]
fn an_edge_of_a_label_that_a_program_numbered_keeps_no_properties() {
    let sent = Named::EdgeLabel("SENT".parse().unwrap());
    let (mut held, _known) = people();
    held.call(3, &sent);
    let nothing = BTreeMap::new();
    let bare = "MATCH (a:Admin) INSERT (a)-[e:SENT {at: NULL}]->(a) SET e.at = NULL";
    let (_answer, _changes) = held.edit(bare, &nothing).unwrap();
    let read = "MATCH (a)-[e:SENT]->(b) RETURN e.at AS at";
    assert_eq!(held.gql(read, &nothing).unwrap().rows(), [[Value::Null]]);
    for text in [
        "MATCH (a:Admin) INSERT (a)-[:SENT {at: 1}]->(a)",
        "MATCH (a)-[e:SENT]->(b) SET e.at = 1",
    ] {
        let failed = held.edit(text, &nothing);
        assert!(matches!(
            failed,
            Err(Failed::Broken(Broken::Fault(Fault::EdgeProperties)))
        ));
    }
}

#[test]
fn an_edge_that_should_have_a_number_and_does_not_is_not_read() {
    let (mut held, _known) = people();
    held.link_unnumbered("KNOWS");
    for text in [
        "MATCH ()-[e:KNOWS]->() RETURN e",
        "MATCH ()-[e]->() RETURN e",
    ] {
        let failed = held.gql(text, &BTreeMap::new());
        assert!(matches!(failed, Err(Failed::Broken(Broken::Unnumbered))));
    }
    let between =
        "MATCH (a:Admin) MATCH (b:Person {name: 'Bob'}) MATCH (a)-[e:KNOWS]->(b) RETURN e";
    let failed = held.gql(between, &BTreeMap::new());
    assert!(matches!(failed, Err(Failed::Broken(Broken::Unnumbered))));
}

#[test]
fn a_graph_that_refuses_to_tell_of_edges_is_not_one_without_any() {
    let (held, _known) = people();
    let between =
        "MATCH (a:Admin) MATCH (b:Person {name: 'Bob'}) MATCH (a)-[e:KNOWS]->(b) RETURN e";
    let refusal = Refusal::Absent;
    let failed = held.refusing(refusal).gql(between, &BTreeMap::new());
    assert!(matches!(failed, Err(Failed::Broken(Broken::Graph(why))) if why == refusal));
}

#[test]
fn an_edge_that_a_query_added_is_between_its_two_ends_by_its_label_alone() {
    let (mut held, _known) = people();
    let among = "MATCH (a:Person {name: 'Bob'}) MATCH (b:Person {name: 'Ada'}) \
                INSERT (a)-[:SENT]->(b), (a)-[:SENT]->(a), (:Person {name: 'Eve'})<-[:SENT]-(b) \
                NEXT MATCH (c:Person) MATCH (d:Person) MATCH (c)-[e:SENT]->(d) \
                RETURN c.name, d.name";
    let other = "MATCH (a:Person {name: 'Bob'}) MATCH (b:Person {name: 'Ada'}) \
                 INSERT (a)-[:SENT]->(b) \
                 NEXT MATCH (a:Person {name: 'Bob'}) MATCH (b:Person {name: 'Ada'}) \
                 MATCH (a)-[e:LIVES]->(b) RETURN a.name";
    for (text, wanted) in [(among, "Ada, Eve; Bob, Ada; Bob, Bob"), (other, "")] {
        let (answer, _changes) = held.edit(text, &BTreeMap::new()).unwrap();
        assert_eq!(sought::rows(&answer), wanted);
    }
}

/// People who know each other since some year, which an index keeps, and by a
/// number of which another keeps one each.
fn since() -> Held {
    let (mut held, _known) = people();
    for text in [
        "MATCH (a:Person)-[e:KNOWS]->(b:Person {name: 'Cyd'}) SET e.age = a.age",
        "MATCH (:Person {name: 'Bob'})-[e:KNOWS]->(b) SET e.name = 'b'",
        "MATCH (:Person)-[e:LIVES]->() SET e.age = 1",
    ] {
        let _edited = held.edit(text, &BTreeMap::new()).unwrap();
    }
    let held = held.indexed(["KNOWS", "age"], Sharing::Many);
    held.indexed(["KNOWS", "name"], Sharing::One).ready()
}

#[test]
fn an_edit_keeps_the_entries_of_the_edges_it_changes() {
    let changes: [(&[&str], isize); 12] = [
        (
            &["MATCH (a:Admin) INSERT (a)-[:KNOWS {age: 1, name: 'n'}]->(a)"],
            2,
        ),
        (&["MATCH (a:Admin) INSERT (a)-[:LIVES {age: 1}]->(a)"], 0),
        (&["MATCH (a:Admin) INSERT (a)-[:KNOWS]->(a)"], 0),
        // Two of the five had one.
        (&["MATCH ()-[e:KNOWS]->() SET e.age = 1"], 3),
        (&["MATCH ()-[e:KNOWS]->() REMOVE e.age"], -2),
        // Some have nothing left, and are other edges to the graph.
        (&["MATCH ()-[e:KNOWS]->() REMOVE e.age, e.name"], -3),
        (&["MATCH ()-[e:LIVES]->() SET e.age = 2"], 0),
        (&["MATCH ()-[e:KNOWS]->() DELETE e"], -3),
        (&["MATCH (n:Person {name: 'Bob'}) DETACH DELETE n"], -2),
        (
            &[
                "MATCH ()-[e:KNOWS {name: 'b'}]->() SET e.age = 1",
                "MATCH ()-[e:KNOWS {name: 'b'}]->() DELETE e",
            ],
            -2,
        ),
        // One gives its number to another.
        (
            &[
                "MATCH ()-[e:KNOWS {name: 'b'}]->(), (:Admin)-[f:KNOWS]->({name: 'Bob'}) \
               SET f.name = e.name, e.name = 'f'",
            ],
            1,
        ),
        (
            &[
                "MATCH ()-[e:KNOWS {name: 'b'}]->(), (:Admin)-[f:KNOWS]->({name: 'Bob'}) \
               SET f.name = e.name DELETE e",
            ],
            -1,
        ),
    ];
    for (texts, gained) in changes {
        let mut held = since();
        let before = held.entries();
        assert_eq!(before, 3);
        let _edited = held.edits(texts).unwrap();
        assert!(held.is_indexed_right(), "{texts:?}");
        let wanted = before.checked_add_signed(gained);
        assert_eq!(Some(held.entries()), wanted, "{texts:?}");
    }
    let twice = "MATCH ()-[e:KNOWS]->() SET e.name = 'x'";
    let failed = since().edit(twice, &BTreeMap::new()).unwrap_err();
    assert!(
        matches!(failed, Failed::Broken(Broken::Fault(Fault::Taken(Some(_))))),
        "{failed}"
    );
}

#[test]
fn an_edit_says_whether_it_returns_anything() {
    let catalog = Catalog::default().learn(&[Named::NodeLabel("Person".parse().unwrap())]);
    let catalog = catalog.unwrap();
    for (text, returns) in [
        ("INSERT (n:Person)", false),
        ("INSERT (n:Person) RETURN n", true),
    ] {
        let parsed = Parsed::gql(text).unwrap();
        let edit = Edit::new(&parsed, &catalog, &BTreeMap::new()).unwrap();
        assert_eq!(edit.tells(), returns, "{text}");
    }
}
