//! What a query does, as it is explained.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_gql::Text;

use crate::graph::asked::Asked;

/// Tables that queries are explained over.
fn asked() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE city (id INT PRIMARY KEY, name TEXT, tags INT[], doc JSONB)",
        "CREATE TABLE person (id INT PRIMARY KEY, name TEXT, age INT, city INT)",
        "CREATE EDGE TABLE knows (FROM person TO person, since INT)",
        "CREATE INDEX lows ON person (lower(name)) WHERE age > 17",
        "CREATE INDEX towns ON person (city, age)",
        "CREATE INDEX years ON knows (since)",
        "CREATE INDEX said ON city USING bm25 (name)",
        "CREATE INDEX had ON city USING gin (tags, doc)",
    ] {
        asked.does(text);
    }
    asked
}

#[test]
fn a_query_is_explained_as_a_tree() {
    let asked = asked();
    let told = include_str!("explained/plans.txt");
    let wrong = told.split("\n\n").filter_map(|case| {
        let (text, plan) = case.split_once('\n').unwrap();
        let explained = asked.explained(text);
        (explained != plan.trim_end()).then(|| format!("{text}\n{explained}"))
    });
    let wrong: Vec<String> = wrong.collect();
    assert!(wrong.is_empty(), "plans.txt:\n{}", wrong.join("\n\n"));
}

#[test]
fn what_only_gql_says_of_a_graph_is_explained_too() {
    let asked = asked();
    let two = "MATCH (a:person {id: 1}), (b:person {id: 2})";
    let explained = |rest: &str| {
        let text = format!("{two} {rest}");
        asked.explained_as(&Text::gql(&text), &BTreeMap::new())
    };
    for (which, edges, shortest) in [
        ("ANY SHORTEST (a)-[:knows]->*(b)", "0..", "one"),
        ("ALL SHORTEST (a)-[:knows]->{1,3}(b)", "1..3", "all"),
        ("SHORTEST 2 (a)-[:knows]->{0,4}(b)", "0..4", "2 paths"),
        (
            "SHORTEST 3 GROUPS (a)-[:knows]->{2,4}(b)",
            "2..4",
            "3 lengths",
        ),
    ] {
        let told = explained(&format!("MATCH p = {which} RETURN p"));
        let hop = format!("Edges: {edges}\n        Shortest: {shortest}");
        assert!(told.contains(&hop), "{which}\n{told}");
    }
    let far = |condition: &str| {
        explained(&format!(
            "MATCH (p:person) LET x = p.age + 1 MATCH (q:person) FILTER {condition} \
             MATCH ANY SHORTEST (p)-[:knows]->+(q) RETURN p.id"
        ))
    };
    let (of_another, of_it) = (far("x = 3"), far("q.age + x = 3"));
    assert!(!of_another.contains("Joined To"), "{of_another}");
    assert!(of_it.contains("Joined To"), "{of_it}");
    let merged = explained("CALL merge_nodes(a, b)");
    assert!(
        merged.starts_with("Merge Nodes on person, person_1\n"),
        "{merged}"
    );
    let refused = explained(
        "OPTIONAL MATCH p = ANY SHORTEST (b)-[:knows]->*(a) CALL refuse_cycle(p) \
         INSERT (a)-[:knows]->(b)",
    );
    assert!(
        refused.contains("Refused If: knows.path IS NOT NULL"),
        "{refused}"
    );
}

#[test]
fn a_parameter_is_known_where_the_condition_of_an_index_asks_for_it() {
    let asked = asked();
    let text = "SELECT id FROM person WHERE lower(name) = $1 AND age > $2";
    let explained = |age| {
        let name = ("1".to_owned(), Value::Text("ada".to_owned()));
        let given = BTreeMap::from([name, ("2".to_owned(), Value::Int64(age))]);
        asked.explained_for(text, &given)
    };
    assert_eq!(
        explained(20),
        "Index Scan using lows on person\n  Index Cond: (lower(name) = $1)\n  \
         Filter: ((lower(person.name) = $1) AND (person.age > 20))"
    );
    // It is not in the index then.
    assert_eq!(
        explained(16),
        "Seq Scan on person\n  Filter: ((lower(person.name) = $1) AND (person.age > 16))"
    );
    let now = BTreeMap::from([("session.now".to_owned(), Value::ZonedDateTime(0, 0, 0))]);
    let told = asked.explained_for("SELECT id FROM person WHERE now() IS NULL", &now);
    assert!(told.contains("(CURRENT_TIMESTAMP)"), "{told}");
}

#[test]
fn rows_to_add_are_no_steps_of_their_own() {
    let mut asked = asked();
    let rows: Vec<_> = (0..2_000).map(|n| format!("({n}, 'x')")).collect();
    let insert = format!("INSERT INTO city (id, name) VALUES {}", rows.join(", "));
    let told = asked.explained(&insert);
    assert!(told.lines().count() < 10, "{} lines", told.lines().count());
    asked.changes(&insert);
}
