//! Queries that are read by a name.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_gql::{Asks, NOW, Parsed, Text, Value};

use crate::graph::asked::Asked;

const TEAM: &str = "CREATE TABLE team (id INTEGER PRIMARY KEY, code TEXT UNIQUE)";
const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, team INTEGER, name TEXT, \
                      age INTEGER)";
const KNOWS: &str = "CREATE EDGE TABLE knows (FROM person TO person, since INTEGER)";
const GROWN: &str = "CREATE VIEW grown AS SELECT id, name, team FROM person WHERE age >= 18";
const TEAMS: &str = "CREATE VIEW teams (code, heads) AS \
                     SELECT t.code, count(g.id) FROM team t LEFT JOIN grown g ON g.team = t.id \
                     GROUP BY t.code";

/// Two teams and four people, some of whom know others, and views of them.
fn there() -> Asked {
    let mut asked = Asked::default();
    asked.together(&[
        TEAM,
        PERSON,
        KNOWS,
        "INSERT INTO team VALUES (1, 'a'), (2, 'b')",
        "INSERT INTO person VALUES (10, 1, 'Ann', 40), (11, 2, 'Bob', 17), (12, NULL, 'Cy', 18), \
         (13, 1, 'Dee', 30)",
        "MATCH (a:person), (b:person) WHERE b.id = a.id + 1 INSERT (a)-[:knows {since: a.id}]->(b)",
    ]);
    asked.does(GROWN);
    asked.does(TEAMS);
    asked
}

#[test]
fn a_view_is_read_as_a_table_is() {
    there().agrees(&[
        (
            "SELECT * FROM grown ORDER BY id",
            "10 | Ann | 1 ; 12 | Cy | NULL ; 13 | Dee | 1",
        ),
        ("SELECT * FROM teams ORDER BY code", "a | 2 ; b | 0"),
        ("SELECT name FROM grown WHERE id = 12", "Cy"),
        ("SELECT name FROM Grown WHERE id = 11", ""),
        (
            "SELECT g.name, t.heads FROM grown g JOIN team ON team.id = g.team JOIN teams t \
          ON t.code = team.code ORDER BY g.name",
            "Ann | 2 ; Dee | 2",
        ),
        ("SELECT max(heads) FROM (SELECT * FROM teams) q", "2"),
        ("WITH grown AS (SELECT 1 AS one) SELECT * FROM grown", "1"),
    ]);
}

//= docs/tables.md#views
//# Rows cannot be changed through a view.
#[test]
fn a_change_reads_views_but_changes_none() {
    let mut asked = there();
    asked.changes("INSERT INTO team SELECT id, name FROM grown WHERE team IS NULL");
    asked.changes("UPDATE person SET age = 50 WHERE id IN (SELECT id FROM grown WHERE team = 1)");
    asked.agrees(&[
        ("SELECT code FROM team ORDER BY id", "a ; b ; Cy"),
        (
            "SELECT id FROM person WHERE age = 50 ORDER BY id",
            "10 ; 13",
        ),
    ]);
    for change in [
        "INSERT INTO grown VALUES (1, 'x', 1)",
        "UPDATE grown SET name = 'x'",
        "DELETE FROM grown",
    ] {
        asked.change_fails(change, "is a query by name");
    }
}

#[test]
fn a_view_of_edges_reads_what_they_go_between() {
    let mut asked = there();
    asked.does("CREATE VIEW ties AS SELECT src, dst, since FROM knows WHERE since > 10");
    asked.agrees(&[(
        "SELECT * FROM ties ORDER BY src",
        "11 | 12 | 11 ; 12 | 13 | 12",
    )]);
}

//= docs/tables.md#views
//# Columns that its tables get later are not in it, not even where it says
//# `SELECT *`.
#[test]
fn a_view_means_what_it_did_after_its_tables_have_more_columns() {
    let mut asked = there();
    asked.does("CREATE VIEW everyone AS SELECT * FROM team");
    // By then `code` could be of either.
    asked.does(
        "CREATE VIEW both_of AS SELECT name, code FROM team, person WHERE person.team = team.id",
    );
    asked.does("ALTER TABLE team ADD COLUMN name TEXT DEFAULT 'none'");
    asked.does("ALTER TABLE person ADD COLUMN code TEXT DEFAULT 'none'");
    asked.agrees(&[
        ("SELECT * FROM everyone ORDER BY id", "1 | a ; 2 | b"),
        (
            "SELECT * FROM both_of ORDER BY name",
            "Ann | a ; Bob | b ; Dee | a",
        ),
        (
            "SELECT * FROM team ORDER BY id",
            "1 | a | none ; 2 | b | none",
        ),
    ]);
}

//= docs/tables.md#views
//# What it reads cannot be dropped, nor change its type, unless the statement
//# says `CASCADE`, which drops the view.
#[test]
fn what_a_view_reads_stays_as_long_as_it_does() {
    let mut asked = there();
    for (statement, view) in [
        ("DROP TABLE team", "teams"),
        ("ALTER TABLE person DROP COLUMN age", "grown"),
        ("ALTER TABLE person ALTER COLUMN age TYPE BIGINT", "grown"),
        ("DROP VIEW grown", "teams"),
    ] {
        asked.sql_fails(statement, &format!("the view {view} needs that"));
    }
    asked.does("ALTER TABLE person ALTER COLUMN age SET NOT NULL");
    asked.does("ALTER TABLE person DROP COLUMN age CASCADE");
    asked.does("ALTER TABLE team DROP COLUMN code");
    for view in ["grown", "teams"] {
        asked.sql_fails(&format!("DROP VIEW {view}"), "there is no view");
        asked.does(&format!("DROP VIEW IF EXISTS {view}"));
    }
}

#[test]
fn a_column_that_no_view_reads_may_go() {
    let mut asked = there();
    asked.does("CREATE VIEW ids AS SELECT id FROM person");
    asked.does("DROP VIEW grown CASCADE");
    asked.does("ALTER TABLE person DROP COLUMN name");
    asked.agrees(&[("SELECT * FROM ids ORDER BY id", "10 ; 11 ; 12 ; 13")]);
}

//= docs/tables.md#views
//# `CREATE OR REPLACE VIEW` keeps the columns that there are and may add more
//# after them.
#[test]
fn a_view_may_take_the_place_of_another() {
    let mut asked = there();
    asked.sql_fails(GROWN, "there is a view called grown");
    asked.does(
        "CREATE OR REPLACE VIEW grown AS SELECT id, name, team, age FROM person WHERE age > 30",
    );
    asked.agrees(&[
        ("SELECT * FROM grown", "10 | Ann | 1 | 40"),
        ("SELECT * FROM teams ORDER BY code", "a | 1 ; b | 0"),
    ]);
    let keeps = "is to keep the columns that it has";
    for (query, why) in [
        ("SELECT id, name FROM person", keeps),
        ("SELECT id, name AS other, team, age FROM person", keeps),
        ("SELECT id, name, name AS team, age FROM person", keeps),
        (
            "SELECT id, code AS name, heads AS team, id AS age FROM team JOIN teams USING (code)",
            "",
        ),
    ] {
        asked.sql_fails(&format!("CREATE OR REPLACE VIEW grown AS {query}"), why);
    }
    asked.sql_fails(
        "CREATE OR REPLACE VIEW grown AS SELECT p.id, p.name, p.team, p.age FROM person p, teams",
        "would read itself",
    );
}

#[test]
fn a_view_shares_its_name_with_nothing() {
    let mut asked = there();
    asked.does("CREATE SEQUENCE s");
    asked.sql_fails(
        "CREATE VIEW team AS SELECT 1 AS one",
        "there is a table called team",
    );
    asked.sql_fails("CREATE VIEW s AS SELECT 1 AS one", "called s");
    asked.sql_fails(
        "CREATE TABLE grown (id INTEGER)",
        "there is a view called grown",
    );
    asked.sql_fails("CREATE SEQUENCE grown", "there is a view called grown");
    asked.sql_fails("DROP TABLE grown", "");
    asked.sql_fails("DROP VIEW team", "there is no view called team");
}

#[test]
fn a_view_is_only_made_of_what_can_be_read() {
    let mut asked = there();
    for (view, why) in [
        ("v AS SELECT id FROM nobody", "nobody"),
        ("v AS SELECT nothing FROM person", "nothing"),
        ("v AS SELECT id, id FROM person", "two columns are named id"),
        (
            "v (a, a) AS SELECT id, name FROM person",
            "two columns are named a",
        ),
        (
            "v (a, b) AS SELECT id FROM person",
            "has 1 columns but 2 are named",
        ),
    ] {
        asked.sql_fails(&format!("CREATE VIEW {view}"), why);
    }
    asked.does("CREATE VIEW v (a) AS SELECT id, name FROM person WHERE id = 10");
    asked.agrees(&[("SELECT a, name FROM v", "10 | Ann")]);
}

#[test]
fn a_view_is_there_for_what_follows_it_at_once() {
    let mut asked = Asked::default();
    let answers = asked.told_together(&[
        TEAM,
        "CREATE VIEW codes AS SELECT code FROM team",
        "INSERT INTO team VALUES (1, 'a')",
        "SELECT * FROM codes",
        "DROP VIEW codes",
        "CREATE VIEW codes AS SELECT id FROM team",
        "SELECT * FROM codes",
    ]);
    assert_eq!(
        answers,
        [[[Value::Text("a".to_owned())]], [[Value::Int32(1)]]]
    );
}

//= docs/tables.md#views
//# SQL reads its query in its place, together with what the statement asks
#[test]
fn a_view_that_looks_for_one_value_goes_by_the_index() {
    let mut asked = there();
    asked.does("CREATE INDEX by_team ON person (team)");
    let looks = asked.held().looks();
    asked.agrees(&[(
        "SELECT name FROM grown WHERE team = 1 ORDER BY id",
        "Ann ; Dee",
    )]);
    assert!(asked.held().looks() > looks, "the index is there to go by");
}

#[test]
fn whoever_goes_by_a_name_hears_that_a_view_takes_it() {
    let mut asked = there();
    asked.writes("INSERT (:loose)-[:tied]->(:loose)");
    for (statement, is_heard) in [
        ("CREATE VIEW fresh AS SELECT id FROM team", false),
        (
            "CREATE OR REPLACE VIEW fresh AS SELECT id FROM team WHERE id > 1",
            true,
        ),
        ("CREATE VIEW loose AS SELECT id FROM team", true),
        ("CREATE VIEW tied AS SELECT id FROM team", true),
        ("DROP VIEW tied", true),
    ] {
        let before = asked.held().catalog().clone();
        asked.does(statement);
        let after = asked.held().catalog();
        assert_eq!(after.mark() > before.mark(), is_heard, "{statement}");
        assert_eq!(
            after.version(),
            before.version().checked_add(1).unwrap(),
            "{statement}"
        );
    }
}

#[test]
fn a_query_asks_what_its_views_may_ask() {
    let mut asked = there();
    asked.does("CREATE VIEW about AS SELECT version() AS v");
    let catalog = asked.held().catalog();
    for (text, asks) in [
        ("SELECT 1 AS one", Asks::Nothing),
        ("SELECT id FROM team", Asks::Nothing),
        ("SELECT id FROM grown", Asks::Nothing),
        ("SELECT version()", Asks::Session),
        ("SELECT v FROM about", Asks::Session),
    ] {
        let parsed = Parsed::of(&Text::sql(text)).unwrap();
        assert_eq!(parsed.shape(catalog).unwrap().asks, asks, "{text}");
    }
}

#[test]
fn what_may_ask_for_the_time_is_told_it() {
    let given = BTreeMap::new();
    let is_told = |text: &Text| {
        let parsed = Parsed::of(text).unwrap();
        let timed = parsed.timed(&given, || Duration::from_secs(1));
        timed.contains_key(NOW)
    };
    for (text, wanted) in [
        ("SELECT 1 AS one", false),
        ("SELECT now()", true),
        // It may be a view that asks, and a column may have the time by default.
        ("SELECT id FROM team", true),
        ("INSERT INTO team VALUES (1, 'a')", true),
    ] {
        assert_eq!(is_told(&Text::sql(text)), wanted, "{text}");
    }
    assert!(!is_told(&Text::gql("MATCH (n) RETURN n.id")));
    assert!(is_told(&Text::gql("INSERT (:team {id: 1})")));
}
