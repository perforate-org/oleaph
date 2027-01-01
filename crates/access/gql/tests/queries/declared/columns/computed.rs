//! Columns that are computed of others, and indexes of what is computed.

use std::collections::BTreeMap;

use oleaph_gql::{USER, Value};

use crate::graph::asked::Asked;

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, price INTEGER, name TEXT, \
                    twice BIGINT GENERATED ALWAYS AS (price * 2) STORED, \
                    small TEXT GENERATED ALWAYS AS (lower(name)) STORED)";

fn asked(statements: &[&str]) -> Asked {
    let mut asked = Asked::default();
    for statement in statements {
        asked.does(statement);
    }
    asked
}

#[test]
fn a_computed_column_follows_what_it_is_computed_of() {
    let mut asked = asked(&[ITEM]);
    asked.changes("INSERT INTO item (no, price, name) VALUES (1, 5, 'Ada'), (2, NULL, 'Bob')");
    asked.writes("INSERT (:item {no: 3, price: 7})");
    let all = "SELECT no, twice, small FROM item ORDER BY no";
    asked.agrees(&[(all, "1 | 10 | ada ; 2 | NULL | bob ; 3 | 14 | NULL")]);
    asked.changes("UPDATE item SET price = price + 1, name = 'EVE' WHERE no = 1");
    asked.writes("MATCH (n:item {no: 2}) SET n.price = 4");
    asked.writes("MATCH (n:item {no: 3}) REMOVE n.price");
    asked.agrees(&[(all, "1 | 12 | eve ; 2 | 8 | bob ; 3 | NULL | NULL")]);
    asked.together(&[
        "UPDATE item SET price = 20 WHERE no = 3",
        "INSERT INTO item (no, price) VALUES (4, 1)",
        "UPDATE item SET price = twice WHERE no >= 3",
    ]);
    asked.agrees(&[(
        all,
        "1 | 12 | eve ; 2 | 8 | bob ; 3 | 80 | NULL ; 4 | 4 | NULL",
    )]);
}

#[test]
fn a_computed_column_follows_what_nodes_that_are_merged_come_to_have() {
    let mut asked = asked(&[
        ITEM,
        "CREATE UNIQUE INDEX once ON item (lower(name))",
        "CREATE EDGE TABLE near (FROM item TO item, far INTEGER, \
         farther INTEGER GENERATED ALWAYS AS (far + 1) STORED)",
    ]);
    asked.changes("INSERT INTO item (no, price, name) VALUES (1, 5, NULL), (2, 6, 'Bob')");
    asked.writes(
        "MATCH (a:item {no: 1}), (b:item {no: 2}) \
         INSERT (a)-[:near {far: 1}]->(b), (b)-[:near {far: 2}]->(b)",
    );
    let merged = "MATCH (a:item {no: 1}), (b:item {no: 2}) CALL merge_nodes(a, b)";
    let all = "SELECT no, price, twice, name, small FROM item ORDER BY no";
    let edges = "SELECT far, farther FROM near";
    let after = [(all, "1 | 5 | 10 | Bob | bob"), (edges, "2 | 3")];
    asked.writes(merged);
    asked.agrees(&after);
    asked.change_fails(
        "INSERT INTO item (no, name) VALUES (3, 'BOB')",
        "only one may",
    );
    // One that is in no table, either way.
    asked.writes("INSERT (:item {no: 4}), (:thing {price: 7, twice: 1, small: 'x'})");
    asked.writes("MATCH (a:item {no: 4}), (b:thing) CALL merge_nodes(a, b)");
    asked.writes(
        "INSERT (:thing {at: 1, price: 8, twice: 1}), (:item {no: 5, price: 9, name: 'C'})",
    );
    asked.writes("MATCH (a:thing {at: 1}), (b:item {no: 5}) CALL merge_nodes(a, b)");
    asked.agrees(&[(
        all,
        "1 | 5 | 10 | Bob | bob ; 4 | 7 | 14 | NULL | NULL ; 5 | 8 | 16 | C | c",
    )]);
}

#[test]
fn nothing_else_says_what_a_computed_column_has() {
    let mut asked = asked(&[ITEM]);
    asked.change_fails("INSERT INTO item (no, twice) VALUES (1, 2)", "twice");
    asked.change_fails(
        "INSERT INTO item (no, twice) OVERRIDING SYSTEM VALUE VALUES (1, 2)",
        "twice",
    );
    asked.gql_fails("INSERT (:item {no: 1, twice: 2})", "twice");
    asked.changes("INSERT INTO item (no, price, twice) VALUES (1, 3, DEFAULT)");
    asked.change_fails("UPDATE item SET twice = 5", "twice");
    asked.gql_fails("MATCH (n:item) SET n.twice = 5", "twice");
    asked.changes("UPDATE item SET twice = DEFAULT, price = 4");
    asked.agrees(&[("SELECT twice FROM item", "8")]);
}

#[test]
fn a_value_that_a_computed_column_cannot_have_is_refused() {
    let mut asked = asked(&["CREATE TABLE t (a INTEGER, \
          b SMALLINT GENERATED ALWAYS AS (a * 2) STORED CHECK (b < 1000), \
          c TEXT NOT NULL GENERATED ALWAYS AS (a::text) STORED)"]);
    asked.changes("INSERT INTO t VALUES (499)");
    asked.change_fails("INSERT INTO t VALUES (500)", "t_b_check");
    asked.change_fails("INSERT INTO t VALUES (40000)", "b");
    asked.change_fails("INSERT INTO t VALUES (NULL)", "c");
    asked.change_fails("UPDATE t SET a = a + 1", "t_b_check");
    asked.agrees(&[("SELECT * FROM t", "499 | 998 | 499")]);
}

#[test]
fn rows_that_were_there_get_what_is_computed_of_them() {
    let mut asked = asked(&["CREATE TABLE t (k INTEGER PRIMARY KEY, a INTEGER)"]);
    asked.changes("INSERT INTO t VALUES (1, 5), (2, NULL), (3, 7)");
    asked.does("ALTER TABLE t ADD COLUMN b INTEGER GENERATED ALWAYS AS (a + 1) STORED");
    let all = "SELECT k, b FROM t ORDER BY k";
    asked.agrees(&[(all, "1 | 6 ; 2 | NULL ; 3 | 8")]);
    asked.changes("INSERT INTO t VALUES (4, 1)");
    asked.agrees(&[(all, "1 | 6 ; 2 | NULL ; 3 | 8 ; 4 | 2")]);
    asked.sql_fails(
        "ALTER TABLE t ADD COLUMN c INTEGER GENERATED ALWAYS AS (b + 1) STORED",
        "computed of one that is computed",
    );
    asked.sql_fails("ALTER TABLE t DROP COLUMN a", "the column b is computed");
    asked.sql_fails(
        "ALTER TABLE t ALTER COLUMN a TYPE BIGINT",
        "others are computed of",
    );
    asked.sql_fails("ALTER TABLE t ALTER COLUMN b SET DEFAULT 3", "computed");
    asked.changes("UPDATE t SET a = 10 WHERE k = 1");
    asked.does("ALTER TABLE t ALTER COLUMN b TYPE TEXT");
    asked.agrees(&[(all, "1 | 11 ; 2 | NULL ; 3 | 8 ; 4 | 2")]);
    asked.changes("UPDATE t SET a = 20 WHERE k = 1");
    asked.does("ALTER TABLE t DROP COLUMN b");
    asked.does("ALTER TABLE t DROP COLUMN a");
}

#[test]
fn what_an_expression_says_of_a_column_is_read_as_it_is() {
    let mut asked = Asked::default();
    for (says, why) in [
        ("b || 'x'", "computed of one that is computed"),
        ("random()", ""),
        ("now()::text", ""),
        ("(SELECT 1)", ""),
        ("nothing + 1", "nothing"),
    ] {
        let text =
            format!("CREATE TABLE t (a INTEGER, b TEXT GENERATED ALWAYS AS ({says}) STORED)");
        asked.sql_fails(&text, why);
    }
    asked.sql_fails(
        "CREATE TABLE t (a INTEGER, b TEXT GENERATED ALWAYS AS (a) VIRTUAL)",
        "",
    );
}

#[test]
fn an_index_of_what_is_computed_tells_rows_apart() {
    let mut asked =
        asked(&["CREATE TABLE person (no INTEGER PRIMARY KEY, mail TEXT, gone BOOLEAN)"]);
    asked.changes("INSERT INTO person VALUES (1, 'Ada@x', false), (2, 'bob@x', false)");
    asked.does("CREATE UNIQUE INDEX mails ON person (lower(mail))");
    asked.change_fails(
        "INSERT INTO person VALUES (3, 'ADA@X', false)",
        "only one may",
    );
    asked.change_fails(
        "UPDATE person SET mail = 'ada@x' WHERE no = 2",
        "only one may",
    );
    asked.changes("UPDATE person SET mail = 'ADA@x' WHERE no = 1");
    asked.changes("INSERT INTO person VALUES (3, NULL, false), (4, NULL, false)");
    asked.agrees(&[("SELECT no FROM person WHERE lower(mail) = 'ada@x'", "1")]);
    asked.sql_fails("CREATE UNIQUE INDEX ON person ((gone))", "only one may");
}

#[test]
fn an_index_of_some_rows_minds_no_others() {
    let mut asked =
        asked(&["CREATE TABLE person (no INTEGER PRIMARY KEY, mail TEXT, gone BOOLEAN)"]);
    asked.changes("INSERT INTO person VALUES (1, 'a', true), (2, 'a', true), (3, 'a', false)");
    asked.sql_fails(
        "CREATE UNIQUE INDEX ON person (mail) WHERE gone",
        "only one may",
    );
    asked.does("CREATE UNIQUE INDEX here ON person (mail) WHERE NOT gone");
    asked.changes("INSERT INTO person VALUES (4, 'a', true), (5, 'a', NULL)");
    asked.change_fails("INSERT INTO person VALUES (6, 'a', false)", "only one may");
    asked.change_fails(
        "UPDATE person SET gone = false WHERE no = 4",
        "only one may",
    );
    asked.changes("UPDATE person SET gone = true WHERE no = 3");
    asked.changes("UPDATE person SET gone = false WHERE no = 4");
    asked.agrees(&[("SELECT no FROM person WHERE mail = 'a' AND NOT gone", "4")]);
}

#[test]
fn a_row_meets_another_by_what_is_computed() {
    let mut asked = asked(&[
        "CREATE TABLE person (no INTEGER PRIMARY KEY, mail TEXT, gone BOOLEAN DEFAULT false)",
        "CREATE UNIQUE INDEX mails ON person (lower(mail)) WHERE NOT gone",
    ]);
    asked.changes("INSERT INTO person VALUES (1, 'Ada')");
    asked.changes(
        "INSERT INTO person VALUES (2, 'ADA'), (3, 'bob') \
         ON CONFLICT (lower(mail)) WHERE NOT gone DO NOTHING",
    );
    let all = "SELECT no, mail FROM person ORDER BY no";
    asked.agrees(&[(all, "1 | Ada ; 3 | bob")]);
    asked.changes(
        "INSERT INTO person VALUES (4, 'BOB') ON CONFLICT ON CONSTRAINT mails \
         DO UPDATE SET mail = excluded.mail",
    );
    asked.agrees(&[(all, "1 | Ada ; 3 | BOB")]);
    asked.changes(
        "INSERT INTO person VALUES (3, 'eve') ON CONFLICT ON CONSTRAINT person_pkey \
         DO UPDATE SET mail = 'Bob'",
    );
    asked.agrees(&[(all, "1 | Ada ; 3 | Bob")]);
    // One that is gone meets none.
    asked.changes(
        "INSERT INTO person VALUES (5, 'ada', true) \
         ON CONFLICT (lower(mail)) WHERE gone = false DO NOTHING",
    );
    asked.agrees(&[(all, "1 | Ada ; 3 | Bob ; 5 | ada")]);
    asked.change_fails(
        "INSERT INTO person VALUES (6, 'ada') ON CONFLICT (lower(mail)) DO NOTHING",
        "no unique",
    );
    asked.changes("INSERT INTO person VALUES (6, 'ada') ON CONFLICT DO NOTHING");
    asked.agrees(&[("SELECT count(*) FROM person", "3")]);
}

#[test]
fn an_index_is_called_by_what_it_computes() {
    let mut asked = asked(&["CREATE TABLE person (no INTEGER PRIMARY KEY, mail TEXT)"]);
    asked.does("CREATE INDEX ON person (lower(mail), no, (no + 1))");
    asked.sql_fails(
        "CREATE INDEX person_lower_no_expr_idx ON person (mail)",
        "person_lower_no_expr_idx",
    );
}

#[test]
fn a_row_meets_another_by_a_computed_column() {
    let mut asked = asked(&["CREATE TABLE t (a INTEGER, s TEXT, \
          b INTEGER GENERATED ALWAYS AS (a % 10) STORED UNIQUE)"]);
    asked.changes("INSERT INTO t VALUES (1, 'x')");
    asked.change_fails("INSERT INTO t VALUES (11, 'y')", "only one may");
    asked.changes(
        "INSERT INTO t VALUES (21, 'y'), (2, 'z') ON CONFLICT (b) \
         DO UPDATE SET a = excluded.a, s = t.s || excluded.s || excluded.b",
    );
    asked.agrees(&[("SELECT * FROM t ORDER BY b", "21 | xy1 | 1 ; 2 | z | 2")]);
}

#[test]
fn an_index_goes_with_a_column_that_it_reads() {
    let mut asked = asked(&[
        "CREATE TABLE t (a INTEGER, b TEXT, c INTEGER)",
        "CREATE UNIQUE INDEX one ON t (lower(b)) WHERE a > 0",
        "CREATE INDEX two ON t ((a + c))",
    ]);
    asked.changes("INSERT INTO t VALUES (1, 'x', 1)");
    asked.sql_fails(
        "ALTER TABLE t ALTER COLUMN b TYPE VARCHAR(9)",
        "an index has",
    );
    asked.does("ALTER TABLE t DROP COLUMN c");
    let catalog = asked.held().catalog();
    let names = catalog
        .each_index()
        .map(|(_, index)| index.name().to_string());
    assert_eq!(names.collect::<Vec<_>>(), ["one"]);
    asked.change_fails("INSERT INTO t VALUES (1, 'X')", "only one may");
    asked.does("DROP INDEX one");
    asked.changes("INSERT INTO t VALUES (1, 'X')");
}

#[test]
fn two_tables_that_have_a_row_compute_the_same() {
    let mut asked = asked(&[
        "CREATE TABLE a (n INTEGER, twice INTEGER GENERATED ALWAYS AS (n * 2) STORED)",
        "CREATE TABLE b (m INTEGER, twice INTEGER GENERATED ALWAYS AS (m + 2) STORED)",
    ]);
    asked.writes("INSERT (:a&b {n: 2, m: 2})");
    asked.agrees(&[("SELECT a.twice, b.twice FROM a, b", "4 | 4")]);
    asked.gql_fails("INSERT (:a&b {n: 3, m: 3})", "twice");
}

#[test]
fn nothing_is_said_of_a_computed_column_alone_and_is_said_of_others() {
    let mut asked = asked(&["CREATE TABLE t (a INTEGER DEFAULT 5, \
          b INTEGER GENERATED ALWAYS AS (1) STORED, k INTEGER)"]);
    asked.changes("INSERT INTO t (a, b, k) VALUES (NULL, DEFAULT, 1)");
    asked.writes("INSERT (:t {a: NULL, b: NULL, k: 2})");
    asked.agrees(&[(
        "SELECT a, b, k FROM t ORDER BY k",
        "NULL | 1 | 1 ; NULL | 1 | 2",
    )]);
}

#[test]
fn a_change_that_is_made_again_is_by_its_own_parameters() {
    let mut asked = asked(&[
        "CREATE TABLE item (no INTEGER PRIMARY KEY, who TEXT DEFAULT SESSION_USER, \
         twice BIGINT GENERATED ALWAYS AS (no * 2) STORED)",
    ]);
    let writes = |of: &mut Asked, text: &str, given: &[(&str, Value)]| {
        let given = given.iter();
        let given = given.map(|(name, value)| ((*name).to_owned(), value.clone()));
        let given: BTreeMap<_, _> = given.collect();
        let _done = of.held_mut().edit(text, &given).unwrap();
    };
    let name = |name: &str| Value::Text(name.to_owned());
    let new = "INSERT (:item {no: $no, twice: $nothing})";
    let given = |no| [("no", Value::Int64(no)), ("nothing", Value::Null)];
    for (no, who) in [(1, "ann"), (2, "bob"), (3, "bob")] {
        let [no, nothing] = given(no);
        writes(&mut asked, new, &[no, nothing, (USER, name(who))]);
    }
    writes(&mut asked, new, &given(4));
    let all = "SELECT no, who, twice FROM item ORDER BY no";
    asked.agrees(&[(
        all,
        "1 | ann | 2 ; 2 | bob | 4 ; 3 | bob | 6 ; 4 | NULL | 8",
    )]);
    let renamed = "MATCH (n:item {no: $no}) SET n.who = $who";
    for (no, who) in [(4, "eve"), (2, "dan")] {
        writes(
            &mut asked,
            renamed,
            &[("no", Value::Int64(no)), ("who", name(who))],
        );
    }
    asked.agrees(&[(all, "1 | ann | 2 ; 2 | dan | 4 ; 3 | bob | 6 ; 4 | eve | 8")]);
}
