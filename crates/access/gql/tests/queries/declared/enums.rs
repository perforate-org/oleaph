//! Columns whose values are labels, in the order that their types say.

use oleaph_gql::{Parsed, Text};

use crate::graph::asked::Asked;

const MOOD: &str = "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')";
const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, m mood DEFAULT 'ok', \
                      each mood[])";
const PEOPLE: &str = "INSERT INTO person VALUES (1, 'happy', '{ok,sad}'), (2, 'sad', NULL), \
                      (3, NULL, NULL)";

/// Three people of some mood or none.
fn there() -> Asked {
    let mut asked = Asked::default();
    for statement in [MOOD, PERSON] {
        asked.does(statement);
    }
    asked.changes(PEOPLE);
    asked
}

//= docs/tables.md#enumerated-types
//# they compare and sort in the order that the type says
#[test]
fn labels_are_in_the_order_that_their_type_says() {
    there().agrees(&[
        (
            "SELECT id, m FROM person ORDER BY m",
            "2 | sad ; 1 | happy ; 3 | NULL",
        ),
        (
            "SELECT id FROM person ORDER BY m DESC NULLS LAST",
            "1 ; 2 ; 3",
        ),
        ("SELECT id FROM person WHERE m > 'sad'", "1"),
        ("SELECT id FROM person WHERE m = 'sad'", "2"),
        ("SELECT id FROM person WHERE m IN ('ok', 'sad')", "2"),
        ("SELECT min(m), max(m) FROM person", "sad | happy"),
        ("SELECT m::text || '!' FROM person WHERE id = 1", "happy!"),
        ("SELECT id FROM person WHERE m::text = 'happy'", "1"),
        ("SELECT enum_range(NULL::mood)", "{sad,ok,happy}"),
        ("SELECT pg_typeof(m) FROM person WHERE id = 1", "mood"),
        (
            "SELECT m, count(*) FROM person GROUP BY m ORDER BY m",
            "sad | 1 ; happy | 1 ; NULL | 1",
        ),
    ]);
}

#[test]
fn a_column_has_labels_of_its_type_alone() {
    let mut asked = there();
    for change in [
        "INSERT INTO person VALUES (4, 'nope')",
        "UPDATE person SET m = 'nope'",
        "INSERT INTO person (id, each) VALUES (4, '{ok,nope}')",
    ] {
        asked.change_fails(change, "invalid input value for enum mood: \"nope\"");
    }
    asked.changes("INSERT INTO person (id) VALUES (4)");
    asked.changes("UPDATE person SET m = 'happy' WHERE m = 'sad'");
    asked.agrees(&[(
        "SELECT id, m FROM person ORDER BY id",
        "1 | happy ; 2 | happy ; 3 | NULL ; 4 | ok",
    )]);
}

#[test]
fn a_type_may_have_more_labels() {
    let mut asked = there();
    asked.does("ALTER TABLE person ADD CONSTRAINT fine CHECK (m >= 'sad')");
    asked.does("CREATE VIEW glad AS SELECT id, m FROM person WHERE m > 'ok'");
    asked.does("ALTER TYPE mood ADD VALUE 'glad' AFTER 'ok'");
    asked.does("ALTER TYPE mood ADD VALUE 'worst' BEFORE 'sad'");
    asked.does("ALTER TYPE mood ADD VALUE 'best'");
    asked.changes("INSERT INTO person VALUES (4, 'best'), (5, 'glad')");
    asked.agrees(&[
        (
            "SELECT enum_range(NULL::mood)",
            "{worst,sad,ok,glad,happy,best}",
        ),
        ("SELECT id FROM person ORDER BY m, id", "2 ; 5 ; 1 ; 4 ; 3"),
        ("SELECT id FROM glad ORDER BY m", "5 ; 1 ; 4"),
    ]);
    // It says what is less than the least that it names, too.
    asked.change_fails("INSERT INTO person VALUES (6, 'worst')", "fine");
    asked.sql_fails("ALTER TYPE mood ADD VALUE 'ok'", "ok");
    asked.does("ALTER TYPE mood ADD VALUE IF NOT EXISTS 'ok'");
    asked.sql_fails("ALTER TYPE mood ADD VALUE 'x' BEFORE 'nope'", "nope");
    asked.sql_fails("ALTER TYPE other ADD VALUE 'x'", "other");
}

//= docs/tables.md#enumerated-types
//# `RENAME VALUE` writes the rows that have the label anew, and is refused
//# while a condition or a view says the label
#[test]
fn a_label_may_be_another() {
    let mut asked = there();
    asked.does("CREATE INDEX by_mood ON person (m)");
    asked.does("ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'");
    asked.does("ALTER TYPE mood RENAME VALUE 'sad' TO 'happier'");
    asked.changes("INSERT INTO person (id) VALUES (4)");
    asked.agrees(&[
        ("SELECT enum_range(NULL::mood)", "{happier,fine,happy}"),
        (
            "SELECT id, m, each FROM person ORDER BY m, id",
            "2 | happier | NULL ; 4 | fine | NULL ; 1 | happy | {fine,happier} ; 3 | NULL | NULL",
        ),
        ("SELECT id FROM person WHERE m = 'happier'", "2"),
    ]);
    asked.change_fails(
        "UPDATE person SET m = 'sad'",
        "invalid input value for enum mood",
    );
    asked.sql_fails("ALTER TYPE mood RENAME VALUE 'sad' TO 'x'", "sad");
    asked.sql_fails("ALTER TYPE mood RENAME VALUE 'fine' TO 'happy'", "happy");
}

//= docs/tables.md#enumerated-types
//# `RENAME VALUE` writes the rows that have the label anew, and is refused
//# while a condition or a view says the label
#[test]
fn a_label_stays_that_a_condition_or_a_view_says() {
    let mut asked = there();
    asked.does("ALTER TABLE person ADD CONSTRAINT fine CHECK (m <> 'ok' OR id > 0)");
    asked.does("CREATE VIEW glad AS SELECT id FROM person WHERE m = 'happy'");
    asked.sql_fails("ALTER TYPE mood RENAME VALUE 'ok' TO 'x'", "fine");
    asked.sql_fails("ALTER TYPE mood RENAME VALUE 'happy' TO 'x'", "glad");
    asked.does("ALTER TYPE mood RENAME VALUE 'sad' TO 'x'");
    asked.does("DROP VIEW glad");
    asked.does("ALTER TYPE mood RENAME VALUE 'happy' TO 'glad'");
}

#[test]
fn a_type_may_have_another_name() {
    let mut asked = there();
    asked.does("CREATE TYPE other AS ENUM ()");
    asked.sql_fails("ALTER TYPE mood RENAME TO other", "other");
    asked.does("ALTER TYPE mood RENAME TO feeling");
    asked.sql_fails("ALTER TYPE mood RENAME TO x", "mood");
    asked.agrees(&[
        ("SELECT enum_first(NULL::feeling)", "sad"),
        ("SELECT id FROM person WHERE m > 'sad'", "1"),
    ]);
    asked.sql_fails("DROP TYPE feeling", "person");
    let types = asked.held().catalog().types();
    let types: Vec<_> = types.map(|(name, _)| name.to_string()).collect();
    assert_eq!(types, ["feeling", "other"]);
}

//= docs/tables.md#enumerated-types
//# A type that a condition or a view names keeps its name.
#[test]
fn a_type_keeps_the_name_that_a_condition_says() {
    let mut asked = there();
    asked.does("ALTER TABLE person ADD CONSTRAINT fine CHECK (id > 0 OR m > 'sad'::mood)");
    asked.sql_fails("ALTER TYPE mood RENAME TO feeling", "fine");
    asked.does("ALTER TABLE person DROP CONSTRAINT fine");
    asked.does("ALTER TYPE mood RENAME TO feeling");
}

//= docs/tables.md#enumerated-types
//# A type with columns of it cannot be dropped, unless the statement says
//# `CASCADE`, which drops the columns.
#[test]
fn a_type_stays_as_long_as_what_is_of_it() {
    let mut asked = there();
    asked.sql_fails(MOOD, "mood");
    asked.sql_fails("DROP TYPE mood", "person");
    asked.does("ALTER TABLE person DROP COLUMN each");
    asked.sql_fails("DROP TYPE mood", "person");
    asked.does("DROP TYPE mood CASCADE");
    asked.agrees(&[("SELECT * FROM person ORDER BY id", "1 ; 2 ; 3")]);
    asked.sql_fails("DROP TYPE mood", "mood");
    asked.does("DROP TYPE IF EXISTS mood");
    asked.does(MOOD);
    asked.does("DROP TYPE mood");
}

//= docs/tables.md#enumerated-types
//# A type that a condition or a view names keeps its name.
#[test]
fn a_type_that_only_an_expression_names_stays_too() {
    let mut asked = there();
    asked.does("CREATE TYPE size AS ENUM ('s', 'l')");
    asked.does("CREATE VIEW large AS SELECT id, 'l'::size AS s FROM person");
    asked.sql_fails("DROP TYPE size", "large");
    asked.sql_fails("ALTER TYPE size RENAME TO other", "large");
    asked.does("DROP TYPE size CASCADE");
    asked.sql_fails("DROP VIEW large", "large");
}

#[test]
fn a_column_may_become_one_of_labels() {
    let mut asked = Asked::default();
    asked.does(MOOD);
    asked.does("CREATE TABLE t (id INTEGER PRIMARY KEY)");
    asked.changes("INSERT INTO t VALUES (1)");
    asked.does("ALTER TABLE t ADD COLUMN m mood NOT NULL DEFAULT 'sad'");
    asked.does("ALTER TABLE t ALTER COLUMN m SET DEFAULT 'happy'::mood");
    asked.changes("INSERT INTO t VALUES (2)");
    asked.agrees(&[("SELECT * FROM t ORDER BY m", "1 | sad ; 2 | happy")]);
    asked.sql_fails(
        "ALTER TABLE t ALTER COLUMN m SET DEFAULT 'nope'",
        "invalid input value for enum mood",
    );
    asked.sql_fails("CREATE TABLE u (m nothing)", "of this type");
}

//= docs/tables.md#enumerated-types
//# A row with a label that the other lacks has it refused.
#[test]
fn a_type_is_made_anew_with_fewer_labels() {
    // What Prisma's migrations say, within one transaction.
    const ANEW: [&str; 7] = [
        "CREATE TYPE \"mood_new\" AS ENUM ('happy', 'sad')",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" DROP DEFAULT",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" TYPE \"mood_new\" \
         USING (\"m\"::text::\"mood_new\")",
        "ALTER TABLE \"person\" ALTER COLUMN \"each\" TYPE \"mood_new\"[] \
         USING (\"each\"::text::\"mood_new\"[])",
        "ALTER TYPE \"mood\" RENAME TO \"mood_old\"",
        "ALTER TYPE \"mood_new\" RENAME TO \"mood\"",
        "DROP TYPE \"mood_old\"",
    ];
    let mut asked = there();
    asked.does(ANEW[0]);
    asked.does(ANEW[1]);
    asked.does(ANEW[2]);
    asked.sql_fails(ANEW[3], "is none of the labels of its type");
    asked.changes("UPDATE person SET each = '{sad,happy}' WHERE id = 1");
    for statement in &ANEW[3..] {
        asked.does(statement);
    }
    asked.does("ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DEFAULT 'sad'");
    asked.changes("INSERT INTO person (id) VALUES (4)");
    asked.agrees(&[
        (
            "SELECT id, m, each FROM person ORDER BY m, id",
            "1 | happy | {sad,happy} ; 2 | sad | NULL ; 4 | sad | NULL ; 3 | NULL | NULL",
        ),
        ("SELECT enum_range(NULL::mood)", "{happy,sad}"),
    ]);
    asked.change_fails(
        "UPDATE person SET m = 'ok'",
        "invalid input value for enum mood",
    );
}

#[test]
fn a_label_that_something_else_says_is_called_otherwise() {
    let mut asked = Asked::default();
    asked.does("CREATE TYPE mood AS ENUM ('ok', 'sad')");
    asked.does("CREATE TABLE person (m mood, says TEXT, CONSTRAINT polite CHECK (says <> 'ok'))");
    asked.does("ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'");
    asked.changes("INSERT INTO person VALUES ('fine', 'yes')");
    asked.change_fails("INSERT INTO person VALUES ('sad', 'ok')", "polite");
}

#[test]
fn a_cast_that_is_there_anyway_may_be_made() {
    let mut asked = there();
    for made in ["varchar AS mood", "mood AS text"] {
        asked.does(&format!("CREATE CAST ({made}) WITH INOUT AS IMPLICIT"));
    }
    asked.sql_fails("CREATE CAST (text AS gone) WITH INOUT", "gone");
    asked.agrees(&[("SELECT m::text FROM person WHERE id = 1", "happy")]);
}

#[test]
fn what_is_of_labels_says_the_labels_of_which_type() {
    let asked = there();
    let of = |text: &str| {
        let parsed = Parsed::of(&Text::sql(text)).unwrap();
        let shape = parsed.shape(asked.held().catalog()).unwrap();
        shape.labelled.into_keys().collect::<Vec<_>>()
    };
    assert_eq!(of("SELECT id FROM person"), Vec::<String>::new());
    assert_eq!(of("SELECT each FROM person"), ["mood"]);
    assert_eq!(of("UPDATE person SET m = $1 WHERE id = 1"), ["mood"]);
}
