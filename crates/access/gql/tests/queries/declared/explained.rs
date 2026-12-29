//! What a query does, as it is explained.

use crate::graph::asked::Asked;

/// Tables that queries are explained over.
fn asked() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE city (id INT PRIMARY KEY, name TEXT)",
        "CREATE TABLE person (id INT PRIMARY KEY, name TEXT, age INT, city INT)",
        "CREATE EDGE TABLE knows (FROM person TO person, since INT)",
        "CREATE INDEX lows ON person (lower(name)) WHERE age > 17",
        "CREATE INDEX towns ON person (city, age)",
        "CREATE INDEX years ON knows (since)",
        "CREATE INDEX said ON city USING bm25 (name)",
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
