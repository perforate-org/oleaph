//! Tables and indexes that come to be, change and go at once with rows.

use oleaph_gql::Value;

use super::text;
use crate::graph::asked::Asked;

const TEAM: &str = "CREATE TABLE team (id INTEGER PRIMARY KEY, code TEXT UNIQUE)";
const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, team INTEGER, name TEXT)";
const KNOWS: &str = "CREATE EDGE TABLE knows (FROM person TO person, since INTEGER)";
const TEAMS: &str = "INSERT INTO team VALUES (1, 'a'), (2, 'b')";
const PEOPLE: &str = "INSERT INTO person VALUES (10, 1, 'Ann'), (11, 2, 'Bob'), (12, NULL, 'Cy')";
const NAMES: &str = "ALTER TABLE person ADD CONSTRAINT theirs FOREIGN KEY (team) REFERENCES team";
const FOUND: &str = "SELECT id FROM person WHERE team = 2";
/// Rows that are not there yet have no `_id` in SQL.
const SINCE: &str = "MATCH (a:person), (b:person) WHERE b.id = a.id + 1 \
                     INSERT (a)-[:knows {since: a.id}]->(b)";
const ONLY_ONE: &str = "only one may";
const GONE: &str = "that is not there";

fn number(number: i32) -> Vec<Value> {
    vec![Value::Int32(number)]
}

/// Those tables with their rows.
fn there() -> Asked {
    let mut asked = Asked::default();
    asked.together(&[TEAM, PERSON, KNOWS, TEAMS, PEOPLE, SINCE]);
    asked
}

#[test]
fn an_index_has_what_was_written_before_it_and_after() {
    let more = "INSERT INTO person VALUES (13, 2, 'Dee')";
    let by_team = "CREATE INDEX by_team ON person (team)";
    let by_since = "CREATE INDEX by_since ON knows (since)";
    for mut asked in [Asked::default(), there()] {
        let is_new = asked.held().nodes().is_empty();
        let before: &[&str] = if is_new {
            &[TEAM, PERSON, KNOWS, TEAMS, PEOPLE, SINCE]
        } else {
            &[]
        };
        let all = [before, &[by_team, more, by_since, FOUND]].concat();
        let answers = asked.told_together(&all);
        let mut found = answers.last().unwrap().clone();
        found.sort_by_key(|row| row[0].as_i128());
        assert_eq!(found, [number(11), number(13)], "is new: {is_new}");
        let looks = asked.held().looks();
        assert_eq!(asked.sql(FOUND).len(), 2);
        assert!(asked.held().looks() > looks, "the index is there to go by");
        let since = asked.sql("SELECT since FROM knows WHERE since > 10");
        assert_eq!(since, [number(11)]);
    }
}

#[test]
fn an_index_has_edges_as_they_are_in_the_end() {
    let mut asked = there();
    asked.together(&[
        "INSERT INTO person VALUES (20, NULL, 'Eve')",
        "CREATE INDEX by_since ON knows (since)",
        "UPDATE knows SET since = 5 WHERE since = 10",
        "UPDATE knows SET since = 11 WHERE since = 11",
        "MATCH (a:person {id: 20}) INSERT (a)-[:knows {since: 20}]->(a)",
    ]);
    let since = asked.sql("SELECT since FROM knows ORDER BY since");
    assert_eq!(since, [number(5), number(11), number(20)]);
    let mut other = there();
    other.together(&[
        "CREATE INDEX by_since ON knows (since DESC)",
        "DELETE FROM knows WHERE since = 11",
    ]);
    other.together(&["MATCH (a:person {id: 11}) INSERT (a)-[:knows {since: 5}]->(a)"]);
    // Rows that were there make way for each other in a new index as well.
    other.not_together(
        &[
            "UPDATE knows SET since = 10 WHERE since = 5",
            "CREATE UNIQUE INDEX one ON knows (since)",
        ],
        ONLY_ONE,
    );
    other.together(&["CREATE UNIQUE INDEX one ON knows (since)"]);
}

#[test]
fn rows_of_new_keys_are_apart_from_those_that_are_there() {
    for mut asked in [Asked::default(), there()] {
        let before: &[&str] = if asked.held().nodes().is_empty() {
            &[TEAM, PERSON, TEAMS, PEOPLE]
        } else {
            &[]
        };
        let one = "CREATE UNIQUE INDEX one ON person (name)";
        let ann = "INSERT INTO person VALUES (14, 1, 'Ann')";
        for order in [[one, ann], [ann, one]] {
            asked.not_together(&[before, &order].concat(), ONLY_ONE);
        }
        asked.together(&[before, &[one]].concat());
        asked.change_fails(ann, ONLY_ONE);
    }
}

#[test]
fn a_table_goes_with_its_last_row() {
    for table in ["team", "knows"] {
        let drops = format!("DROP TABLE {table}");
        let empties = format!("DELETE FROM {table}");
        // Whether they were there before makes no difference.
        let mut asked = there();
        asked.not_together(&[&drops], "is not empty");
        asked.together(&[&empties, &drops]);
        let mut new = Asked::default();
        let made = [TEAM, PERSON, KNOWS, TEAMS, PEOPLE, SINCE];
        new.not_together(&[&made[..], &[&drops]].concat(), "is not empty");
        new.together(&[&made[..], &[&empties, &drops]].concat());
        new.sql_fails(&drops, "no table called");
    }
}

#[test]
fn a_column_has_rows_that_were_there_keep_to_it() {
    let level = "ALTER TABLE person ADD COLUMN level INTEGER NOT NULL DEFAULT 7";
    let kind = "ALTER TABLE knows ADD COLUMN kind INTEGER NOT NULL DEFAULT 8";
    let told = "SELECT level FROM person";
    let mut asked = there();
    let answers = asked.told_together(&[level, kind, told]);
    assert_eq!(answers, [vec![number(7); 3]]);
    assert_eq!(asked.sql("SELECT kind FROM knows"), vec![number(8); 2]);
    let mut new = Asked::default();
    let made = [TEAM, PERSON, KNOWS, PEOPLE, SINCE];
    let told_new = new.told_together(&[&made[..], &[level, kind, told]].concat());
    assert_eq!(told_new.last().unwrap(), &vec![number(7); 3]);
    assert_eq!(new.sql("SELECT kind FROM knows"), vec![number(8); 2]);
    new.not_together(
        &["ALTER TABLE person ADD COLUMN mail TEXT NOT NULL"],
        "may not be null",
    );
}

#[test]
fn what_is_to_be_there_in_the_end_is_so_by_the_latest_tables() {
    let later = format!("{NAMES} DEFERRABLE INITIALLY DEFERRED");
    let first = "ALTER TABLE person ADD CONSTRAINT named FOREIGN KEY (name) REFERENCES team (code)";
    let stray = "INSERT INTO person VALUES (15, 3, 'a')";
    let comes = "INSERT INTO team VALUES (3, 'c')";
    let named = "UPDATE person SET name = 'a'";
    let drops = "ALTER TABLE person DROP CONSTRAINT named";
    let mut asked = there();
    asked.together(&[named, first, &later]);
    // The reference that is owed to is in another place once the first went.
    asked.not_together(&[stray, drops], GONE);
    asked.together(&[stray, drops, comes]);
    // One that went is owed nothing.
    let mut other = there();
    other.together(&[named, first, &later]);
    other.together(&[stray, "ALTER TABLE person DROP CONSTRAINT theirs"]);
}

#[test]
fn a_row_names_one_that_came_with_it() {
    let mut asked = Asked::default();
    let made = [TEAM, PERSON, TEAMS, PEOPLE];
    let stray = "INSERT INTO person VALUES (15, 3, 'Fay')";
    let goes = "DELETE FROM team WHERE id = 2";
    for (ends, why) in [(stray, GONE), (goes, "name this one by")] {
        asked.not_together(&[&made[..], &[NAMES, ends]].concat(), why);
    }
    asked.not_together(&[&made[..], &[stray, NAMES]].concat(), GONE);
    asked.together(&[&made[..], &[NAMES]].concat());
    let rows = asked.sql("SELECT p.name FROM person p JOIN team t ON t.id = p.team ORDER BY p.id");
    assert_eq!(rows, [[text("Ann")], [text("Bob")]]);
}
