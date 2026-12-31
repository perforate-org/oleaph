//! What one `DROP` of several names takes away.

use oleaph_gql::{Definition, Parsed, Text, Unfit};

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

/// What falls with what the SQL `text` takes away of what `asked` has.
fn falling(asked: &Asked, text: &str) -> Vec<String> {
    let catalog = asked.held().catalog();
    let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(text)) else {
        panic!("{text} declares nothing");
    };
    let definition = Definition::of(&defining, catalog).unwrap();
    let mut pieces = definition.pieces();
    let first = pieces.next().unwrap();
    let fallout = if pieces.next().is_some() {
        definition.fallout(catalog)
    } else {
        first.fallout(catalog)
    };
    let needs = fallout.needs().iter();
    let needs = needs.map(|need| format!("{} needs {}", need.what(), need.on()));
    needs.collect()
}

/// `needs` of what falls are told before that falls with `text`, and nothing else does.
fn falls(asked: &mut Asked, text: &str, needs: &[&str]) {
    assert_eq!(falling(asked, text), needs, "{text}");
    asked.does(text);
    let none: [String; 0] = [];
    assert_eq!(falling(asked, text), none, "{text}, again");
}

#[test]
fn all_that_needs_something_falls_with_it() {
    let mut asked = having();
    for text in [
        "ALTER TABLE note ADD COLUMN m mood",
        "ALTER TABLE note ADD COLUMN n INT DEFAULT nextval('one')",
        "ALTER TABLE note ADD COLUMN twice INT GENERATED ALWAYS AS (n * 2) STORED",
        "CREATE DOMAIN fine AS size",
        "ALTER TABLE note ADD COLUMN f fine",
        "CREATE VIEW notes AS SELECT m, twice FROM note",
    ] {
        asked.does(text);
    }
    falls(
        &mut asked,
        "DROP TYPE mood CASCADE",
        &[
            "column m of table note needs type mood",
            "view notes needs column m of table note",
        ],
    );
    falls(
        &mut asked,
        "DROP TYPE size CASCADE",
        &[
            "type fine needs type size",
            "column f of table note needs type fine",
        ],
    );
    falls(
        &mut asked,
        "DROP SEQUENCE one CASCADE",
        &["default value for column n of table note needs sequence one"],
    );
    falls(
        &mut asked,
        "ALTER TABLE note DROP COLUMN n CASCADE",
        &["column twice of table note needs column n of table note"],
    );
    falls(
        &mut asked,
        "DROP TABLE team, person CASCADE",
        &[
            "view teams needs table team",
            "view few needs view teams",
            "constraint note_who_fkey on table note needs table person",
        ],
    );
}

#[test]
fn what_is_in_a_schema_falls_with_it_once() {
    let mut asked = Asked::default();
    for text in [
        "CREATE SCHEMA s",
        "CREATE TABLE s.a (id INT PRIMARY KEY, no SERIAL)",
        "CREATE TABLE s.b (id INT REFERENCES s.a)",
        "CREATE VIEW s.v AS SELECT id FROM s.a",
        "CREATE SEQUENCE s.\"Q\"",
        "CREATE TABLE c (id INT REFERENCES s.a, n INT DEFAULT nextval('s.\"Q\"'))",
    ] {
        asked.does(text);
    }
    let needs = [
        "table s.a needs schema s",
        "table s.b needs schema s",
        "view s.v needs schema s",
        "sequence s.\"Q\" needs schema s",
        "constraint c_id_fkey on table c needs table s.a",
        "default value for column n of table c needs sequence s.\"Q\"",
    ];
    assert_eq!(falling(&asked, "DROP SCHEMA s"), needs);
    falls(&mut asked, "DROP SCHEMA s CASCADE", &needs);
}

#[test]
fn what_nobody_needs_falls_alone() {
    let mut asked = having();
    asked.does("CREATE TABLE own (id INT PRIMARY KEY, up INT REFERENCES own, no SERIAL)");
    for text in ["DROP TABLE nothing", "DROP TABLE own", "DROP INDEX leads"] {
        let none: [String; 0] = [];
        assert_eq!(falling(&asked, text), none, "{text}");
    }
    let needs = ["constraint own_up_fkey on table own needs column id of table own"];
    assert_eq!(falling(&asked, "ALTER TABLE own DROP COLUMN id"), needs);
    let counted = ["column no of table own needs sequence own_no_seq"];
    assert_eq!(falling(&asked, "DROP SEQUENCE own_no_seq"), counted);
}
