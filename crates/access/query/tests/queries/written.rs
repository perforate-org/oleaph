//! Queries whose answers are written out.

use std::collections::BTreeMap;

use oleaph_graph::GlobalVertexId;
use oleaph_query::{Named, Queries, Refused, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, Link, Node, add, cluster, learn, name};

/// Who is in the graph, with their ages.
const PEOPLE: [(&str, Option<i64>); 4] = [
    ("Ada", Some(31)),
    ("Bob", Some(25)),
    ("Cyd", Some(40)),
    ("Dan", None),
];
const CITIES: [&str; 2] = ["Rome", "Oslo"];
const EDGES: [(usize, &str, usize); 8] = [
    (0, "KNOWS", 1),
    (0, "KNOWS", 2),
    (1, "KNOWS", 2),
    (2, "KNOWS", 0),
    (2, "KNOWS", 3),
    (0, "LIVES", 4),
    (1, "LIVES", 4),
    (2, "LIVES", 5),
];

/// Queries, and their rows in the order of the text they come to.
const ANSWERS: &[(&str, &str)] = &[
    // What to begin with.
    ("RETURN 1 + 2 AS three", "3"),
    ("MATCH (n) RETURN n.name", "Ada; Bob; Cyd; Dan; Oslo; Rome"),
    ("MATCH (n:Person) RETURN n.name", "Ada; Bob; Cyd; Dan"),
    ("MATCH (n:Admin&Person) RETURN n.name", "Ada"),
    ("MATCH (n:Admin|City) RETURN n.name", "Ada; Oslo; Rome"),
    ("MATCH (n:!Person) RETURN n.name", "Oslo; Rome"),
    ("MATCH (n:Ghost) RETURN n.name", ""),
    ("MATCH (n {name: 'Bob'}) RETURN n.age", "25"),
    ("MATCH (n:Person) RETURN n.nothing", "-; -; -; -"),
    // Conditions.
    (
        "MATCH (n:Person) WHERE n.age > 30 RETURN n.name",
        "Ada; Cyd",
    ),
    ("MATCH (n:Person) WHERE NOT n.age > 30 RETURN n.name", "Bob"),
    ("MATCH (n:Person) WHERE n.age IS NULL RETURN n.name", "Dan"),
    (
        "MATCH (n:Person) WHERE n.age IS NOT NULL AND n.age <> 25 RETURN n.name",
        "Ada; Cyd",
    ),
    (
        "MATCH (n:Person) WHERE n.age = 25 OR n.name = 'Dan' RETURN n.name",
        "Bob; Dan",
    ),
    ("MATCH (n:Person) WHERE n.age > $least RETURN n.name", "Cyd"),
    (
        "MATCH (n) WHERE n IS LABELED City RETURN n.name",
        "Oslo; Rome",
    ),
    (
        "MATCH (n:Person) WHERE n IS NOT LABELED Admin RETURN n.name",
        "Bob; Cyd; Dan",
    ),
    // Hops.
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "Ada, Bob; Ada, Cyd; Bob, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    ("MATCH (a {name: 'Ada'})<-[:KNOWS]-(b) RETURN b.name", "Cyd"),
    (
        "MATCH (a {name: 'Ada'})-[:KNOWS]-(b) RETURN b.name",
        "Bob; Cyd; Cyd",
    ),
    (
        "MATCH (a {name: 'Ada'})-[]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a {name: 'Ada'})-[:KNOWS|LIVES]->(b) RETURN b.name",
        "Bob; Cyd; Rome",
    ),
    (
        "MATCH (a {name: 'Ada'})-[:!KNOWS]->(b) RETURN b.name",
        "Rome",
    ),
    ("MATCH (a {name: 'Ada'})-[:GHOST]->(b) RETURN b.name", ""),
    ("MATCH (a {name: 'Ada'})~[:KNOWS]~(b) RETURN b.name", ""),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:LIVES]->(c) RETURN a.name, c.name",
        "Ada, Oslo; Ada, Rome; Bob, Oslo; Cyd, Rome",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(a) RETURN a.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a)-[:LIVES]->(c)<-[:LIVES]-(b) WHERE a.name < b.name RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome",
    ),
    (
        "MATCH (a:Admin), (c:City) RETURN a.name, c.name",
        "Ada, Oslo; Ada, Rome",
    ),
    (
        "MATCH (a:Admin) MATCH (a)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    ("MATCH (a:Admin)-[e:LIVES]->(c) RETURN e", "LIVES(Ada Rome)"),
    // Walks.
    (
        "MATCH (a:Admin)-[:KNOWS]->{1,2}(b) RETURN b.name",
        "Ada; Bob; Cyd; Cyd; Dan",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->{0,1}(b) RETURN b.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->{2}(b) RETURN b.name",
        "Ada; Cyd; Dan",
    ),
    (
        "MATCH TRAIL (a:Admin)-[:KNOWS]->*(b:Person {name: 'Dan'}) RETURN b.name",
        "Dan; Dan; Dan; Dan",
    ),
    (
        "MATCH p = (a:Admin)-[:LIVES]->{1,1}(c) RETURN path_length(p)",
        "1",
    ),
    (
        "MATCH p = (a:Admin)-[:KNOWS]->{2}(b:Person {name: 'Dan'}) RETURN p, elements(p) AS parts",
        "{nodes: [(Ada) (Cyd) (Dan)], edges: [KNOWS(Ada Cyd) KNOWS(Cyd Dan)]}, [(Ada) KNOWS(Ada Cyd) (Cyd) KNOWS(Cyd Dan) (Dan)]",
    ),
    (
        "MATCH p = (a:Admin)-[:KNOWS]->{2}(b:Person {name: 'Dan'}) RETURN path_length(p)",
        "2",
    ),
    // Parts of the graph as values.
    (
        "MATCH (a:Admin)-[:LIVES]->(c) RETURN [a, c] AS both, RECORD {who: a.name, home: c} AS all",
        "[(Ada) (Rome)], {who: Ada, home: (Rome)}",
    ),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c) RETURN a IS SOURCE OF e, c IS SOURCE OF e, c IS DESTINATION OF e, e IS DIRECTED",
        "true, false, true, true",
    ),
    (
        "MATCH (a:Admin), (b:City) RETURN SAME(a, b), SAME(a, a), ALL_DIFFERENT(a, b), ALL_DIFFERENT(a, b, a)",
        "false, true, true, false; false, true, true, false",
    ),
    (
        "MATCH (a:Admin)-[:KNOWS]->(b) MATCH (b)-[:KNOWS]->(c) RETURN count(DISTINCT c) AS n, count(*) AS all",
        "3, 3",
    ),
    (
        "MATCH (a:Admin) RETURN a.age + 1, a.age + 2 UNION RETURN 3 + 4, 5 + 6",
        "32, 33; 7, 11",
    ),
    (
        "MATCH (a:Person), (b) WHERE ELEMENT_ID(a) = ELEMENT_ID(b) RETURN b.name",
        "Ada; Bob; Cyd; Dan",
    ),
    // Patterns side by side.
    (
        "MATCH (a:Admin)-[:KNOWS]->() MATCH (a)-[:LIVES]->() RETURN a.name",
        "Ada; Ada",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b:Person), (a)-[:LIVES]->(c:City) RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome; Ada, Cyd, Rome; Bob, Cyd, Rome; Cyd, Ada, Oslo; Cyd, Dan, Oslo",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) MATCH (a:Person)-[:LIVES]->(c) RETURN a.name, b.name, c.name",
        "Ada, Bob, Rome; Ada, Cyd, Rome; Bob, Cyd, Rome; Cyd, Ada, Oslo; Cyd, Dan, Oslo",
    ),
    // Lists.
    (
        "FOR x IN [5, 6] WITH ORDINALITY i RETURN x, i",
        "5, 1; 6, 2",
    ),
    ("FOR x IN $nothing RETURN x", ""),
    ("FOR x IN [5, 6] WITH OFFSET i RETURN x, i", "5, 0; 6, 1"),
    // What need not be there.
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:LIVES]->(c) RETURN a.name, c.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Dan, -",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:KNOWS]->(b) RETURN count(*) AS friends } RETURN a.name, friends",
        "Ada, 2; Bob, 1; Cyd, 2; Dan, 0",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS home } RETURN a.name, home",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
    ),
    (
        "MATCH (a:Person) OPTIONAL CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS home } RETURN a.name, home",
        "Ada, Rome; Bob, Rome; Cyd, Oslo; Dan, -",
    ),
    // Results.
    (
        "MATCH (n:Person) RETURN count(*) AS all, count(n.age) AS aged, sum(n.age) AS sum, min(n.age) AS min, max(n.age) AS max",
        "4, 3, 96, 25, 40",
    ),
    (
        "MATCH (n:Ghost) RETURN count(*) AS all, sum(n.age) AS sum",
        "0, -",
    ),
    (
        "MATCH (a)-[:LIVES]->(c) RETURN c.name, count(*) AS homes GROUP BY c.name",
        "Oslo, 1; Rome, 2",
    ),
    (
        "MATCH (a)-[:LIVES]->(c) RETURN c.name AS city, collect_list(a.age) AS ages GROUP BY c.name",
        "Oslo, [40]; Rome, [31 25]",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN DISTINCT a.name",
        "Ada; Bob; Cyd",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN count(DISTINCT a) AS who",
        "3",
    ),
    ("FOR n IN [3, 1, 2] RETURN n * 2 AS twice", "2; 4; 6"),
    (
        "MATCH (n:Person) LET next = n.age + 1 RETURN next",
        "-; 26; 32; 41",
    ),
    (
        "MATCH (n:Admin) RETURN n.name UNION ALL MATCH (n:City) RETURN n.name",
        "Ada; Oslo; Rome",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name EXCEPT ALL MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Ada; Cyd; Dan",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name INTERSECT ALL MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (a:Person) OPTIONAL MATCH (a)-[:LIVES]->(c) LET is = c IS LABELED City RETURN a.name, is",
        "Ada, true; Bob, true; Cyd, true; Dan, -",
    ),
    (
        "MATCH (a:Admin)-[:LIVES]->(c) YIELD c MATCH (a:Admin)-[:KNOWS]->(b) RETURN c.name, a.name, b.name",
        "Rome, Ada, Bob; Rome, Ada, Cyd",
    ),
    (
        "MATCH (a:Admin)-[:LIVES]->(c) CALL (a) { MATCH (c:City) RETURN count(*) AS n } RETURN n",
        "2",
    ),
    (
        "MATCH (:Person)-[:KNOWS]->(b) RETURN b.name INTERSECT MATCH (:Admin)-[:KNOWS]->(b) RETURN b.name",
        "Bob; Cyd",
    ),
    (
        "MATCH (:Admin)-[e]->(b) LET is = e IS LABELED KNOWS RETURN b.name, is",
        "Bob, true; Cyd, true; Rome, false",
    ),
    (
        "MATCH (n:Person) RETURN n.name EXCEPT MATCH (n:Admin) RETURN n.name",
        "Bob; Cyd; Dan",
    ),
    (
        "MATCH (n:Person) RETURN n NEXT MATCH (n)-[:LIVES]->(c) RETURN n.name, c.name",
        "Ada, Rome; Bob, Rome; Cyd, Oslo",
    ),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c.name AS at, 'home' AS kind UNION ALL MATCH (a)-[:KNOWS]->(b) RETURN b.name AS at, 'friend' AS kind } LET one = 1 RETURN a.name, at, kind, one",
        "Ada, Bob, friend, 1; Ada, Cyd, friend, 1; Ada, Rome, home, 1; Bob, Cyd, friend, 1; Bob, Rome, home, 1; Cyd, Ada, friend, 1; Cyd, Dan, friend, 1; Cyd, Oslo, home, 1",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) RETURN DISTINCT b NEXT RETURN count(*) AS n",
        "4",
    ),
    (
        "MATCH (a:Person)-[:KNOWS]->(b) RETURN DISTINCT b AS a NEXT MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name",
        "Ada, Bob; Ada, Cyd; Bob, Cyd; Cyd, Ada; Cyd, Dan",
    ),
    (
        "MATCH (a:Person)-[:LIVES]->(c) RETURN a.name AS a, a.age AS b, c.name AS c UNION ALL MATCH (a:Admin) RETURN a.name AS a, 1 AS b, 'here' AS c NEXT LET d = 7 RETURN a, b, c, d",
        "Ada, 1, here, 7; Ada, 31, Rome, 7; Bob, 25, Rome, 7; Cyd, 40, Oslo, 7",
    ),
    (
        "MATCH (n:Person) RETURN CASE WHEN n.age > 30 THEN 'old' ELSE 'young' END AS is",
        "old; old; young; young",
    ),
    (
        "MATCH (n:Admin) RETURN upper(n.name) || '!' AS loud, char_length(n.name) AS length",
        "ADA!, 3",
    ),
    ("MATCH (n:Admin) RETURN n", "(Ada)"),
];

/// Expressions of values alone, and what they are.
const VALUES: &[(&str, &str)] = &[
    ("trim('  a b  ') || '.'", "a b."),
    ("TRIM(LEADING 'x' FROM 'xxaxx')", "axx"),
    ("TRIM(TRAILING 'x' FROM 'xxaxx')", "xxa"),
    ("TRIM(BOTH 'x' FROM 'xxaxx')", "a"),
    ("TRIM(BOTH NULL FROM 'xxaxx')", "NULL"),
    ("left('héllo', 2)", "hé"),
    ("right('héllo', 4)", "éllo"),
    ("right('héllo', 9)", "héllo"),
    ("left('a', NULL)", "NULL"),
    ("lower('ÀB')", "àb"),
    ("char_length('é')", "1"),
    ("byte_length('é')", "2"),
    ("byte_length(X'0102FF')", "3"),
    ("cardinality([1, 2, 3])", "3"),
    ("cardinality(RECORD {a: 1, b: 2})", "2"),
    ("abs(-3)", "3"),
    ("abs(NULL)", "NULL"),
    ("lower(NULL)", "NULL"),
    ("(RECORD {a: 1, b: 2}).b", "2"),
    ("(RECORD {a: 1, b: 2}).c", "NULL"),
    ("floor(2.5)", "2"),
    ("ceil(2.5)", "3"),
    ("sqrt(CAST(9 AS FLOAT64))", "3"),
    ("exp(CAST(0 AS FLOAT64))", "1"),
    ("ln(CAST(1 AS FLOAT64))", "0"),
    ("log10(CAST(100 AS FLOAT64))", "2"),
    ("log(CAST(2 AS FLOAT64), CAST(8 AS FLOAT64))", "3"),
    ("sin(CAST(0 AS FLOAT64))", "0"),
    ("cos(CAST(0 AS FLOAT64))", "1"),
    ("tan(CAST(0 AS FLOAT64))", "0"),
    ("asin(CAST(0 AS FLOAT64))", "0"),
    ("acos(CAST(1 AS FLOAT64))", "0"),
    ("atan(CAST(0 AS FLOAT64))", "0"),
    ("sinh(CAST(0 AS FLOAT64))", "0"),
    ("cosh(CAST(0 AS FLOAT64))", "1"),
    ("tanh(CAST(0 AS FLOAT64))", "0"),
    ("degrees(radians(CAST(180 AS FLOAT64)))", "180"),
    ("cot(radians(CAST(45 AS FLOAT64))) > 0.99", "true"),
    ("CAST(2.0 AS INT64)", "2"),
    ("mod(7, 4)", "3"),
    ("power(CAST(2 AS FLOAT64), CAST(3 AS FLOAT64))", "8"),
    ("-(2 + 3) * 4 - 6 / 2", "-23"),
    ("nullif(1, 1)", "NULL"),
    ("nullif(1, 2)", "1"),
    ("nullif(NULL, 2)", "NULL"),
    ("coalesce(NULL, 2, 3)", "2"),
    ("TRUE XOR FALSE", "true"),
    ("TRUE XOR TRUE", "false"),
    ("NOT NULL", "NULL"),
    ("(1 = 1) IS TRUE", "true"),
    ("(1 = 2) IS NOT FALSE", "false"),
    ("(NULL = 2) IS UNKNOWN", "true"),
    ("(1 = 2) IS UNKNOWN", "false"),
    ("1 IS NULL", "false"),
    ("NULL IS NOT NULL", "false"),
    ("CAST('a' AS STRING)", "a"),
    ("CASE 2 WHEN 1 THEN 'one' WHEN 2 THEN 'two' END", "two"),
    ("CASE 3 WHEN 1 THEN 'one' ELSE 'more' END", "more"),
    ("CASE WHEN 1 = 2 THEN 'one' END", "NULL"),
];

/// Queries that say how their rows are ordered, and their rows.
const ORDERED: &[(&str, &str)] = &[
    (
        "MATCH (n:Person) RETURN n.name ORDER BY n.name DESC",
        "Dan; Cyd; Bob; Ada",
    ),
    (
        "MATCH (n:Person) RETURN n.name ORDER BY n.age LIMIT 2",
        "Bob; Ada",
    ),
    (
        "MATCH (n) RETURN n.name ORDER BY n.name OFFSET 1 LIMIT 2",
        "Bob; Cyd",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name, count(*) AS c GROUP BY a.name ORDER BY count(*) DESC, a.name",
        "Ada, 2; Cyd, 2; Bob, 1",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN a.name AS who, count(*) AS c GROUP BY a.name ORDER BY c, who DESC",
        "Bob, 1; Cyd, 2; Ada, 2",
    ),
    (
        "MATCH (a)-[:KNOWS]->(b) RETURN DISTINCT a.name AS who ORDER BY who LIMIT 2",
        "Ada; Bob",
    ),
];

/// Queries that fail over the values they find, and why.
const FAILING: &[(&str, &str)] = &[
    ("FOR x IN 3 RETURN x", "FOR wants a list"),
    (
        "MATCH (a:Admin)-[e:LIVES]->(c) RETURN e.since",
        "the properties of an edge are not supported yet",
    ),
    (
        "MATCH (a:Admin) LET x = a.age RETURN x.name",
        "only a node or a record has properties",
    ),
    (
        "MATCH (a:Admin) LET x = a.age FILTER x IS LABELED Admin RETURN x",
        "only a node or an edge has labels",
    ),
    (
        "MATCH (a:Person) RETURN a.name LIMIT $least",
        "LIMIT and OFFSET want a number of rows",
    ),
];

/// Queries that are refused, and what for.
const REFUSED: &[(&str, &str)] = &[
    (
        "MATCH (n:Person) RETURN n NEXT RETURN n.name UNION ALL RETURN 'one more'",
        "a set operation after NEXT",
    ),
    ("INSERT (:Person)", "a change"),
    (
        "START TRANSACTION READ ONLY RETURN 1 AS x",
        "a transaction of several queries",
    ),
    ("RETURN 1 AS x COMMIT", "a transaction of several queries"),
    (
        "MATCH (a) WHERE EXISTS { MATCH (a)-[]->(b) } RETURN a",
        "a query within an expression",
    ),
    (
        "MATCH (a)-[:KNOWS]->*(b) RETURN b",
        "a path of any length that may repeat an edge",
    ),
    (
        "MATCH (a) RETURN VALUE { MATCH (b) RETURN count(*) } AS c",
        "a query within an expression",
    ),
    (
        "MATCH p = ANY SHORTEST (a:Admin)-[:KNOWS]->*(b) RETURN b",
        "a shortest path",
    ),
    ("RETURN SESSION_USER AS who", "SESSION_USER"),
    ("RETURN CURRENT_DATE AS today", "the current time"),
    ("USE elsewhere MATCH (a) RETURN a", "USE"),
    (
        "MATCH (a:Person) CALL (a) { MATCH (a)-[:LIVES]->(c) RETURN c AS a } RETURN a.name",
        "a second variable a",
    ),
    (
        "CALL something(1) YIELD x RETURN x",
        "a call of a procedure",
    ),
    (
        "MATCH (a) SEARCH a IN (VECTOR INDEX near FOR [1.0] LIMIT 2) SCORE AS s RETURN a",
        "SEARCH",
    ),
];

/// A cluster that holds the graph, and the names of its nodes.
async fn people() -> (Cluster, BTreeMap<u64, &'static str>) {
    let cluster = cluster(11).await;
    let labels = ["Person", "Admin", "City"].map(|label| Named::NodeLabel(name(label)));
    let edges = ["KNOWS", "LIVES"].map(|label| Named::EdgeLabel(name(label)));
    let properties = ["name", "age"].map(|property| Named::Property(name(property)));
    let names: Vec<_> = labels.into_iter().chain(edges).chain(properties).collect();
    let catalog = learn(&cluster, &names).await;
    let mut nodes = Vec::new();
    for (who, age) in PEOPLE {
        let mut node = Node::default();
        node.labels.push("Person");
        node.labels.extend((who == "Ada").then_some("Admin"));
        let _none = node.properties.insert("name", Value::Text(who.to_owned()));
        node.properties
            .extend(age.map(|age| ("age", Value::Int64(age))));
        nodes.push(node);
    }
    nodes.extend(CITIES.map(|city| Node {
        labels: vec!["City"],
        properties: BTreeMap::from([("name", Value::Text(city.to_owned()))]),
    }));
    let links = EDGES.map(|(from, label, to)| Link { from, label, to });
    let added = add(&cluster, &catalog, &nodes, &links).await;
    let who = PEOPLE.iter().map(|(who, _)| *who).chain(CITIES);
    let known = added.into_iter().map(GlobalVertexId::to_bits).zip(who);
    let known = known.collect();
    (cluster, known)
}

/// `value` in few characters, its nodes by their names.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other values are numbers, or shown as they are"
)]
fn shown(value: &Value, known: &BTreeMap<u64, &str>) -> String {
    match value {
        Value::Null => "-".to_owned(),
        Value::Text(text) => text.clone(),
        Value::Bool(is) => is.to_string(),
        Value::List(entries) => {
            let entries: Vec<_> = entries.iter().map(|entry| shown(entry, known)).collect();
            format!("[{}]", entries.join(" "))
        }
        Value::Record(fields) => {
            let field = |wanted: &str| {
                let found = fields.iter().find(|(name, _)| **name == *wanted);
                found.map(|(_, held)| held)
            };
            let who = |id: Option<&Value>| match id {
                Some(Value::Uint64(id)) => known[id],
                other => panic!("no node: {other:?}"),
            };
            if let Some(Value::Text(label)) = field("label") {
                format!("{label}({} {})", who(field("from")), who(field("to")))
            } else if let Some(id) = field("id") {
                format!("({})", who(Some(id)))
            } else {
                let fields = fields.iter();
                let fields = fields.map(|(name, held)| format!("{name}: {}", shown(held, known)));
                format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
            }
        }
        other => other
            .as_i128()
            .map_or_else(|| format!("{other:?}"), |number| number.to_string()),
    }
}

#[test]
fn queries_are_answered_as_written() {
    SimRuntime::with_seed(11).block_on(async {
        let (cluster, known) = people().await;
        let queries = Queries::new(&cluster);
        let parameters = BTreeMap::from([
            ("least".to_owned(), Value::Int64(31)),
            ("nothing".to_owned(), Value::Null),
        ]);
        let mut wrong = Vec::new();
        let sorted = ANSWERS.iter().map(|asked| (asked, true));
        for ((text, wanted), is_sorted) in sorted.chain(ORDERED.iter().map(|asked| (asked, false)))
        {
            let answer = match queries.gql(HERE, text, &parameters).await {
                Ok(answer) => answer,
                Err(error) => {
                    wrong.push(format!("{text}\n  failed: {error}"));
                    continue;
                }
            };
            let rows = answer.rows().iter().map(|row| {
                let row: Vec<_> = row.iter().map(|value| shown(value, &known)).collect();
                row.join(", ")
            });
            let mut rows: Vec<_> = rows.collect();
            if is_sorted {
                rows.sort();
            }
            let rows = rows.join("; ");
            if rows != *wanted {
                wrong.push(format!("{text}\n  wanted: {wanted}\n  found:  {rows}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn expressions_are_computed_as_written() {
    SimRuntime::with_seed(14).block_on(async {
        let (cluster, _known) = people().await;
        let queries = Queries::new(&cluster);
        let mut wrong = Vec::new();
        for (text, wanted) in VALUES {
            let query = format!("RETURN {text} AS value");
            let found = match queries.gql(HERE, &query, &BTreeMap::new()).await {
                Ok(answer) => answer.rows()[0][0].to_string(),
                Err(error) => error.to_string(),
            };
            if found != *wanted {
                wrong.push(format!("{text}\n  wanted: {wanted}\n  found:  {found}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn columns_are_named_as_the_query_says() {
    SimRuntime::with_seed(13).block_on(async {
        let (cluster, _known) = people().await;
        let queries = Queries::new(&cluster);
        let text = "MATCH (n:Admin) RETURN n.name, n.age AS age";
        let answer = queries.gql(HERE, text, &BTreeMap::new()).await.unwrap();
        assert_eq!(answer.columns(), ["n.name", "age"]);
    });
}

#[test]
fn a_query_that_cannot_go_on_says_why() {
    SimRuntime::with_seed(15).block_on(async {
        let (cluster, _known) = people().await;
        let queries = Queries::new(&cluster);
        let parameters = BTreeMap::from([("least".to_owned(), Value::Int64(-1))]);
        for (text, why) in FAILING {
            let answer = queries.gql(HERE, text, &parameters).await;
            let said = answer.map_err(|error| error.to_string());
            assert_eq!(said, Err((*why).to_owned()), "{text}");
        }
    });
}

#[test]
fn what_is_not_supported_is_refused() {
    SimRuntime::with_seed(12).block_on(async {
        let (cluster, _known) = people().await;
        let queries = Queries::new(&cluster);
        for (text, what) in REFUSED {
            let answer = queries.gql(HERE, text, &BTreeMap::new()).await;
            let refused = match &answer {
                Err(Unanswered::Refused(Refused::Unsupported(refused))) => refused,
                other => panic!("{text}: {other:?}"),
            };
            assert_eq!(refused, what, "{text}");
        }
        let answer = queries.gql(HERE, "RETURN $x AS x", &BTreeMap::new()).await;
        assert!(
            matches!(answer, Err(Unanswered::Refused(Refused::Parameter(_)))),
            "a parameter that has no value: {answer:?}"
        );
    });
}

#[test]
fn a_node_is_shown_with_what_it_keeps_by_names_learned_since() {
    SimRuntime::with_seed(15).block_on(async {
        let cluster = cluster(15).await;
        let queries = Queries::new(&cluster);
        let late = || async {
            let parameters = BTreeMap::new();
            let answer = queries.gql(HERE, "MATCH (n:Late) RETURN n", &parameters);
            answer.await.unwrap().rows().to_vec()
        };
        assert!(late().await.is_empty(), "nobody has the label yet");
        let names = [
            Named::NodeLabel(name("Late")),
            Named::Property(name("name")),
        ];
        let catalog = learn(&cluster, &names).await;
        let node = Node {
            labels: vec!["Late"],
            properties: BTreeMap::from([("name", Value::Text("Eve".to_owned()))]),
        };
        let added = add(&cluster, &catalog, &[node], &[]).await;
        let record = |fields: Vec<(&str, Value)>| {
            let fields = fields.into_iter();
            Value::Record(fields.map(|(name, held)| (name.to_owned(), held)).collect())
        };
        let shown = record(vec![
            ("id", Value::Uint64(added[0].to_bits())),
            ("labels", Value::List(vec![Value::Text("Late".to_owned())])),
            (
                "properties",
                record(vec![("name", Value::Text("Eve".to_owned()))]),
            ),
        ]);
        assert_eq!(late().await, [vec![shown]]);
    });
}
