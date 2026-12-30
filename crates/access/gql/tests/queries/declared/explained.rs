//! What a query does, as it is explained.

use std::collections::BTreeMap;

use leaph_gql::Value;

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
