//! Columns and values of a type that is another and rules.

use crate::graph::asked::Asked;

const POSITIVE: &str = "CREATE DOMAIN positive AS INTEGER CHECK (VALUE > 0)";
const EMAIL: &str = "CREATE DOMAIN email AS TEXT DEFAULT 'x@y' NOT NULL \
                     CONSTRAINT has_at CHECK (VALUE LIKE '%@%')";
const PERSON: &str = "CREATE TABLE person (id positive PRIMARY KEY, mail email, age positive)";

/// Two people, one of no age.
fn there() -> Asked {
    let mut asked = Asked::default();
    for statement in [POSITIVE, EMAIL, PERSON] {
        asked.does(statement);
    }
    asked.changes("INSERT INTO person VALUES (1, 'a@b', 31), (2, 'c@d', NULL)");
    asked
}

const OF_POSITIVE: &str = "value for domain positive violates check constraint \"positive_check\"";
const OF_EMAIL: &str = "value for domain email violates check constraint \"has_at\"";
const NO_EMAIL: &str = "domain email does not allow null values";

//= docs/tables.md#domains
//# Every value of a column of one keeps to its rules, and so does what is `CAST`
//# to it.
#[test]
fn a_column_has_only_what_its_domain_allows() {
    let mut asked = there();
    for (change, why) in [
        ("INSERT INTO person VALUES (0, 'a@b', 1)", OF_POSITIVE),
        ("INSERT INTO person VALUES (3, 'a@b', -1)", OF_POSITIVE),
        ("INSERT INTO person VALUES (3, 'ab', 1)", OF_EMAIL),
        ("INSERT INTO person VALUES (3, NULL, 1)", NO_EMAIL),
        ("UPDATE person SET age = age - 31", OF_POSITIVE),
        ("UPDATE person SET mail = NULL WHERE id = 2", NO_EMAIL),
        (
            "INSERT INTO person VALUES (1, 'a@b', 1) ON CONFLICT (id) DO UPDATE SET age = 0",
            OF_POSITIVE,
        ),
    ] {
        asked.change_fails(change, why);
    }
    asked.changes("UPDATE person SET age = age + 1 WHERE age < 40");
    // What says nothing of the column has the default of its type.
    asked.changes("INSERT INTO person (id) VALUES (3)");
    asked.agrees(&[(
        "SELECT id, mail, age FROM person ORDER BY id",
        "1 | a@b | 32 ; 2 | c@d | NULL ; 3 | x@y | NULL",
    )]);
}

#[test]
fn a_value_is_one_of_a_domain_or_the_query_fails() {
    let asked = there();
    asked.agrees(&[
        ("SELECT 5::positive + 1", "6"),
        ("SELECT CAST('a@b' AS email) || '!'", "a@b!"),
        ("SELECT NULL::positive IS NULL", "t"),
        ("SELECT id::positive FROM person ORDER BY id", "1 ; 2"),
    ]);
    asked.query_fails("SELECT 0::positive", OF_POSITIVE);
    asked.query_fails("SELECT NULL::email", NO_EMAIL);
    asked.query_fails("SELECT (id - 1)::positive FROM person", OF_POSITIVE);
}

#[test]
fn a_domain_of_a_domain_keeps_to_the_rules_of_both() {
    let mut asked = there();
    asked.does("CREATE DOMAIN small AS positive CHECK (VALUE < 10)");
    asked.does("CREATE TABLE t (a small, b small DEFAULT 4)");
    asked.changes("INSERT INTO t (a) VALUES (9)");
    let other = "value for domain small violates check constraint";
    asked.change_fails(
        "INSERT INTO t (a) VALUES (10)",
        &format!("{other} \"small_check\""),
    );
    asked.change_fails(
        "INSERT INTO t (a) VALUES (0)",
        &format!("{other} \"positive_check\""),
    );
    asked.agrees(&[("SELECT a, b FROM t", "9 | 4")]);
    asked.sql_fails("DROP DOMAIN positive", "a column of the table person needs");
    asked.changes("DELETE FROM person");
    asked.does("DROP TABLE person");
    asked.sql_fails("DROP DOMAIN positive", "the domain small goes by it");
}

//= docs/tables.md#domains
//# What is there already is held against it: a new rule that some row does not
//# meet is refused.
#[test]
fn a_domain_comes_to_hold_back_only_what_no_row_has() {
    let mut asked = there();
    let adds = "ALTER DOMAIN positive ADD CONSTRAINT low CHECK (VALUE < 31)";
    asked.sql_fails(adds, "violates check constraint \"low\"");
    asked.changes("INSERT INTO person VALUES (100, 'a@b', 31)");
    asked.changes("DELETE FROM person WHERE id = 100");
    asked.changes("UPDATE person SET age = 30 WHERE age = 31");
    asked.does(adds);
    let low = "value for domain positive violates check constraint \"low\"";
    asked.change_fails("INSERT INTO person VALUES (31, 'a@b', 1)", low);
    asked.query_fails("SELECT 31::positive", low);
    asked.does("ALTER DOMAIN positive RENAME CONSTRAINT low TO tiny");
    let tiny = "value for domain positive violates check constraint \"tiny\"";
    asked.change_fails("INSERT INTO person VALUES (31, 'a@b', 1)", tiny);
    asked.does("ALTER DOMAIN positive DROP CONSTRAINT tiny");
    asked.changes("INSERT INTO person VALUES (31, 'a@b', 1)");
    asked.sql_fails("ALTER DOMAIN positive DROP CONSTRAINT tiny", "tiny");
    asked.does("ALTER DOMAIN positive DROP CONSTRAINT IF EXISTS tiny");

    asked.sql_fails(
        "ALTER DOMAIN positive SET NOT NULL",
        "domain positive does not allow null values",
    );
    asked.does("ALTER DOMAIN email DROP NOT NULL");
    asked.changes("UPDATE person SET mail = NULL WHERE id = 1");
    asked.does("ALTER DOMAIN email SET DEFAULT 'q@r'");
    asked.changes("INSERT INTO person (id) VALUES (5)");
    asked.does("ALTER DOMAIN email DROP DEFAULT");
    asked.changes("INSERT INTO person (id) VALUES (6)");
    asked.agrees(&[(
        "SELECT id, mail FROM person ORDER BY id",
        "1 | NULL ; 2 | c@d ; 5 | q@r ; 6 | NULL ; 31 | a@b",
    )]);
}

#[test]
fn a_column_comes_to_be_of_a_domain_and_of_none() {
    let mut asked = there();
    asked.does("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER)");
    asked.changes("INSERT INTO t VALUES (1, 0)");
    let to = "ALTER TABLE t ALTER COLUMN n TYPE positive";
    asked.sql_fails(to, OF_POSITIVE);
    asked.changes("UPDATE t SET n = 1");
    asked.does(to);
    asked.change_fails("UPDATE t SET n = 0", OF_POSITIVE);
    asked.does("ALTER TABLE t ALTER COLUMN n TYPE INTEGER");
    asked.changes("UPDATE t SET n = 0");
    asked.does("ALTER TABLE t ADD COLUMN mail email");
    asked.agrees(&[("SELECT id, n, mail FROM t", "1 | 0 | x@y")]);
    asked.change_fails("UPDATE t SET mail = 'xy'", OF_EMAIL);
    asked.does("CREATE DOMAIN must AS TEXT NOT NULL");
    asked.sql_fails(
        "ALTER TABLE t ADD COLUMN other must",
        "domain must does not allow null values",
    );
}

#[test]
fn what_needs_a_domain_keeps_it() {
    let mut asked = there();
    asked.sql_fails(POSITIVE, "there is a type called positive");
    asked.sql_fails(
        "CREATE TYPE positive AS ENUM ('a')",
        "there is a type called positive",
    );
    asked.sql_fails("CREATE DOMAIN odd AS nope", "nope");
    asked.sql_fails("CREATE DOMAIN odd AS INT CHECK (VALUE > now()::text)", "");
    asked.sql_fails("DROP DOMAIN nope", "there is no type called nope");
    asked.does("DROP DOMAIN IF EXISTS nope");
    asked.does("CREATE TABLE t (n INTEGER, CONSTRAINT c CHECK (n::positive < 9))");
    asked.changes("DELETE FROM person");
    asked.does("DROP TABLE person");
    asked.sql_fails("DROP DOMAIN positive", "c");
    asked.does("ALTER TABLE t DROP CONSTRAINT c");
    asked.does("DROP DOMAIN positive");
    asked.does("CREATE TABLE u (id INTEGER PRIMARY KEY, mail email)");
    asked.changes("INSERT INTO u VALUES (1, 'a@b')");
    asked.does("DROP DOMAIN email CASCADE");
    asked.agrees(&[("SELECT * FROM u", "1")]);
}

#[test]
fn a_domain_of_labels_goes_by_what_they_are() {
    let mut asked = Asked::default();
    asked.does("CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')");
    asked.does("CREATE DOMAIN fine AS mood DEFAULT 'happy' CHECK (VALUE <> 'sad')");
    asked.does("CREATE TABLE t (id INTEGER PRIMARY KEY, m fine)");
    asked.changes("INSERT INTO t VALUES (1, 'ok')");
    let why = "value for domain fine violates check constraint \"fine_check\"";
    asked.change_fails("INSERT INTO t VALUES (2, 'sad')", why);
    asked.sql_fails(
        "ALTER TYPE mood RENAME VALUE 'sad' TO 'low'",
        "the domain fine goes by it",
    );
    asked.sql_fails("DROP TYPE mood", "needs the type mood");
    asked.does("ALTER TYPE mood RENAME VALUE 'ok' TO 'good'");
    asked.does("ALTER TYPE mood ADD VALUE 'bad' BEFORE 'sad'");
    asked.changes("INSERT INTO t VALUES (2, 'bad')");
    asked.changes("INSERT INTO t (id) VALUES (3)");
    asked.change_fails("INSERT INTO t VALUES (4, 'sad')", why);
    asked.agrees(&[(
        "SELECT id, m FROM t ORDER BY m",
        "2 | bad ; 1 | good ; 3 | happy",
    )]);
    asked.does("DROP TYPE mood CASCADE");
    asked.agrees(&[("SELECT * FROM t ORDER BY id", "1 ; 2 ; 3")]);
    asked.query_fails("SELECT 'ok'::fine", "fine");
}

#[test]
fn a_domain_goes_by_another_name_with_all_that_are_of_it() {
    let mut asked = there();
    asked.does("CREATE DOMAIN small AS positive CHECK (VALUE < 10)");
    asked.does("CREATE TYPE mood AS ENUM ('ok')");
    asked.does("CREATE TABLE t (n small)");
    for taken in ["email", "mood", "\"Email\""] {
        asked.sql_fails(
            &format!("ALTER DOMAIN positive RENAME TO {taken}"),
            "there is a type called",
        );
    }
    asked.sql_fails(
        "ALTER TYPE mood RENAME TO email",
        "there is a type called email",
    );
    asked.does("ALTER DOMAIN positive RENAME TO \"Positive\"");
    asked.does("ALTER DOMAIN \"Positive\" RENAME TO more");
    for (domain, insert) in [
        ("small", "INSERT INTO t VALUES (0)"),
        ("more", "INSERT INTO person VALUES (0, 'a@b', 1)"),
    ] {
        let why = format!("value for domain {domain} violates check constraint \"positive_check\"");
        asked.change_fails(insert, &why);
    }
    asked.query_fails("SELECT 0::positive", "positive");
    // A rule says what it is of by its name.
    asked.does("CREATE DOMAIN odd AS INT CHECK (VALUE::more <> 2)");
    asked.sql_fails(
        "ALTER DOMAIN more RENAME TO less",
        "the domain odd goes by it",
    );
}

#[test]
fn only_those_of_a_domain_go_by_its_new_name() {
    let mut asked = Asked::default();
    asked.does("CREATE DOMAIN low AS INT CHECK (VALUE > 0)");
    asked.does("CREATE DOMAIN high AS INT CHECK (VALUE < 9)");
    asked.does("CREATE DOMAIN odd AS \"LOW\" CHECK (VALUE <> 5)");
    asked.does("CREATE DOMAIN even AS high CHECK (VALUE <> 5)");
    asked.does("ALTER DOMAIN low RENAME TO least");
    asked.query_fails("SELECT 0::odd", "violates check constraint \"low_check\"");
    asked.query_fails("SELECT 9::even", "violates check constraint \"high_check\"");
    asked.agrees(&[("SELECT 1::least, 1::odd, 0::even", "1 | 1 | 0")]);
}

#[test]
fn what_says_something_by_a_domain_says_it_by_what_that_is_now() {
    let mut asked = there();
    asked.does(
        "CREATE TABLE t (n INTEGER, m INTEGER GENERATED ALWAYS AS (n::positive + 1) STORED, \
         o INTEGER, CHECK (o::positive < 90))",
    );
    asked.changes("INSERT INTO t (n, o) VALUES (6, 6)");
    asked.changes("DELETE FROM t");
    asked.does("ALTER DOMAIN positive ADD CONSTRAINT low CHECK (VALUE <> 6)");
    let low = "value for domain positive violates check constraint \"low\"";
    asked.change_fails("INSERT INTO t (n) VALUES (6)", low);
    asked.change_fails("INSERT INTO t (o) VALUES (6)", low);
    asked.changes("INSERT INTO t (n, o) VALUES (5, 5)");
}
