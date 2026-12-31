//! What one `DROP` of several names takes away.

use crate::graph::asked::{Asked, listed};

/// All that is there, by its kind.
fn there(asked: &Asked) -> Vec<String> {
    let catalog = asked.held().catalog();
    let tables = catalog.standing().map(|(rows, _)| catalog.called(rows));
    let indexes = catalog
        .indexes()
        .iter()
        .map(|(_, index)| index.name().clone());
    let sequences = catalog.separate().map(|(name, _)| name.clone());
    let views = catalog.views().map(|(name, _)| name.clone());
    let all = tables.chain(indexes).chain(sequences).chain(views);
    all.map(|name| name.to_string()).collect()
}

fn having() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE team (no INT PRIMARY KEY, lead INT)",
        "CREATE TABLE person (no INT PRIMARY KEY, team INT REFERENCES team)",
        "ALTER TABLE team ADD CONSTRAINT led FOREIGN KEY (lead) REFERENCES person",
        "CREATE TABLE note (no INT PRIMARY KEY, who INT REFERENCES person)",
        "CREATE VIEW teams AS SELECT no FROM team",
        "CREATE VIEW few AS SELECT no FROM teams",
        "CREATE INDEX leads ON team (lead)",
        "CREATE SEQUENCE one",
        "CREATE SEQUENCE two",
        "CREATE TYPE mood AS ENUM ('ok')",
        "CREATE TYPE size AS ENUM ('big')",
    ] {
        asked.does(text);
    }
    asked
}

//= docs/tables.md#what-a-table-checks
//# `DROP TABLE team, person` drops all of them or none, whatever they need of
//# each other.
#[test]
fn all_of_it_goes_whatever_it_needs_of_each_other() {
    let mut asked = having();
    asked.does("DROP VIEW teams, TEAMS, few");
    asked.does("DROP TABLE team, person CASCADE");
    asked.does("DROP SEQUENCE two, one");
    asked.does("DROP TYPE size, mood");
    assert_eq!(there(&asked), ["note", "note_pkey"]);
    asked.changes("INSERT INTO note VALUES (1, 7)");
    assert_eq!(listed(&asked.sql("SELECT who FROM note")), ["7"]);
}

//= docs/tables.md#what-a-table-checks
//# `DROP TABLE team, person` drops all of them or none, whatever they need of
//# each other.
#[test]
fn none_of_it_goes_where_one_of_it_is_needed_or_is_not_there() {
    let mut asked = having();
    let before = there(&asked);
    for (text, why) in [
        ("DROP TABLE team, person", "teams"),
        ("DROP TABLE note, person, team", "teams"),
        ("DROP TABLE note, none CASCADE", "none"),
        ("DROP VIEW few, none", "none"),
        ("DROP INDEX leads, none", "none"),
        ("DROP SEQUENCE one, none", "none"),
        ("DROP TYPE mood, none", "none"),
    ] {
        asked.sql_fails(text, why);
        assert_eq!(there(&asked), before, "{text}");
    }
    asked.does("DROP VIEW few, teams");
    asked.sql_fails("DROP TABLE person, team", "note_who_fkey");
    asked.does("DROP TABLE IF EXISTS person, none, note, team");
    assert_eq!(there(&asked), ["one", "two"]);
}

#[test]
fn a_table_goes_after_the_edges_that_go_with_it() {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE person (no INT PRIMARY KEY)",
        "CREATE TABLE pet (no INT PRIMARY KEY)",
        "CREATE EDGE TABLE knows (FROM person TO person)",
        "CREATE EDGE TABLE owns (FROM person TO pet)",
    ] {
        asked.does(text);
    }
    asked.sql_fails("DROP TABLE person, knows, pet", "owns");
    asked.does("DROP TABLE person, knows, owns");
    assert_eq!(there(&asked), ["pet", "pet_pkey"]);
}

#[test]
fn nothing_is_tied_to_what_a_table_that_goes_takes_with_it() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no INT PRIMARY KEY)");
    asked.writes("INSERT (:person {no: 1}), (:person&boss {no: 2}), (:pet {no: 3})");
    let catalog = asked.held().catalog();
    let (person, _) = catalog.standing().next().unwrap();
    let leaving = catalog.leave(person).unwrap();
    let mut asked = asked.with(|held| held.by(leaving));
    for (from, to) in [(1, 3), (3, 1)] {
        let text = format!("MATCH (a {{no: {from}}}), (b {{no: {to}}}) INSERT (a)-[:likes]->(b)");
        asked.gql_fails(&text, "the table person is being dropped");
    }
    asked.writes("MATCH (a {no: 2}), (b {no: 3}) INSERT (a)-[:likes]->(b)");
}
