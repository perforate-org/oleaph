//! Functions that give rows.

use std::collections::BTreeMap;

use oleaph_gql::{Allowed, Catalog, Extent, Permit, Right, Selected, Text};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

const ABOVE: &str = "CREATE FUNCTION above(low INT) RETURNS SETOF item LANGUAGE sql STABLE \
                     AS 'SELECT * FROM item WHERE no > low ORDER BY no'";
const PAIRS: &str = "CREATE FUNCTION pairs(of_no INT, more TEXT DEFAULT '!') \
                     RETURNS TABLE (n BIGINT, said TEXT, how mood) LANGUAGE sql \
                     AS 'SELECT no, name || more, ''ok''::mood FROM item WHERE no = of_no'";

/// Some functions, and a table with three rows.
fn there() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)",
        "CREATE TYPE mood AS ENUM ('sad', 'ok')",
        ABOVE,
        PAIRS,
        "CREATE FUNCTION nos() RETURNS SETOF INT LANGUAGE sql AS 'SELECT no FROM item'",
        "CREATE FUNCTION up(n INT) RETURNS TABLE (m INT) LANGUAGE sql STRICT \
         AS 'SELECT generate_series(1, n)'",
        "CREATE FUNCTION one(of_no INT) RETURNS item LANGUAGE sql \
         AS 'SELECT * FROM item WHERE no = of_no'",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b'), (3, 2, 'c')");
    asked
}

#[test]
fn what_gives_rows_is_read_as_a_table() {
    there().agrees(&[
        ("SELECT * FROM above(1)", "2 | NULL | b ; 3 | 2 | c"),
        ("SELECT name FROM above(1) AS x WHERE x.no = 3", "c"),
        (
            "SELECT i.no, a.name FROM item AS i, above(i.no) AS a ORDER BY 1, 2",
            "1 | b ; 1 | c ; 2 | c",
        ),
        (
            "SELECT i.no, a.name FROM item AS i LEFT JOIN above(i.no + 1) AS a ON true ORDER BY 1",
            "1 | c ; 2 | NULL ; 3 | NULL",
        ),
        ("SELECT * FROM pairs(1)", "1 | a! | ok"),
        ("SELECT b, c FROM pairs(2, '?') AS p (a, b, c)", "b? | ok"),
        ("SELECT * FROM pairs(7)", ""),
        ("SELECT nos.nos FROM nos() ORDER BY 1 DESC", "3 ; 2 ; 1"),
        ("SELECT sum(n) FROM nos() AS n", "6"),
        (
            "SELECT no FROM item WHERE no IN (SELECT nos()) AND size > 5",
            "1",
        ),
        (
            "SELECT no, up(size) FROM item WHERE no <> 1",
            "3 | 1 ; 3 | 2",
        ),
        ("SELECT * FROM up(NULL)", ""),
        ("SELECT * FROM up(2)", "1 ; 2"),
        ("SELECT * FROM one(3)", "3 | 2 | c"),
        ("SELECT * FROM one(9)", "NULL | NULL | NULL"),
        (
            "SELECT * FROM above(1) WITH ORDINALITY",
            "2 | NULL | b | 1 ; 3 | 2 | c | 2",
        ),
        (
            "SELECT x, n FROM up(2) WITH ORDINALITY AS u (x, n)",
            "1 | 1 ; 2 | 2",
        ),
    ]);
}

#[test]
fn others_may_read_what_gives_rows() {
    let mut asked = there();
    for text in [
        "CREATE VIEW late AS SELECT no, name FROM above(1)",
        "CREATE FUNCTION names() RETURNS SETOF TEXT LANGUAGE sql \
         AS 'SELECT name FROM above(0) ORDER BY name DESC'",
        "CREATE TABLE copy (no INT, size INT, name TEXT)",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO copy SELECT * FROM above(2)");
    asked.agrees(&[
        ("SELECT * FROM late ORDER BY no", "2 | b ; 3 | c"),
        ("SELECT * FROM names()", "c ; b ; a"),
        ("SELECT * FROM copy", "3 | 2 | c"),
    ]);
    // The view stays when what it reads does something else.
    asked.does(
        "CREATE OR REPLACE FUNCTION above(low INT) RETURNS SETOF item LANGUAGE sql \
         AS 'SELECT * FROM item WHERE no = low'",
    );
    asked.agrees(&[("SELECT * FROM late", "1 | a")]);
}

#[test]
fn what_takes_the_place_of_a_function_gives_the_same_rows() {
    let mut asked = there();
    let other = "cannot change return type of existing function";
    for (text, why) in [
        ("nos() RETURNS INT LANGUAGE sql AS 'SELECT 1'", other),
        (
            "nos() RETURNS SETOF BIGINT LANGUAGE sql AS 'SELECT 1'",
            other,
        ),
        (
            "above(low INT) RETURNS TABLE (no INT, size INT, name TEXT) LANGUAGE sql \
             AS 'SELECT * FROM item'",
            other,
        ),
        (
            "pairs(of_no INT, more TEXT DEFAULT '!') RETURNS TABLE (n BIGINT, told TEXT, how mood) \
             LANGUAGE sql AS 'SELECT 1, ''a'', ''ok''::mood'",
            other,
        ),
        (
            "pairs(of_no INT, more TEXT DEFAULT '!') RETURNS TABLE (n BIGINT, said TEXT) \
             LANGUAGE sql AS 'SELECT 1, ''a'''",
            other,
        ),
    ] {
        asked.sql_fails(&format!("CREATE OR REPLACE FUNCTION {text}"), why);
    }
    // The only column may be called otherwise, or not at all.
    for text in [
        "up(n INT) RETURNS TABLE (k INT) LANGUAGE sql AS 'SELECT 7'",
        "up(n INT) RETURNS SETOF INT LANGUAGE sql AS 'SELECT 8'",
    ] {
        asked.does(&format!("CREATE OR REPLACE FUNCTION {text}"));
    }
    asked.agrees(&[("SELECT * FROM up(1)", "8")]);
}

//= docs/tables.md#functions
//# A function that gives the rows of a table goes with the table.
#[test]
fn the_rows_of_a_table_need_that() {
    let mut asked = there();
    asked.sql_fails("DROP TABLE item", "above");
    asked.does("ALTER TABLE item RENAME TO thing");
    asked.does("ALTER TABLE thing ADD COLUMN more INT DEFAULT 4");
    asked.does(
        "CREATE OR REPLACE FUNCTION above(low INT) RETURNS SETOF thing LANGUAGE sql \
         AS 'SELECT * FROM thing WHERE no > low'",
    );
    asked.agrees(&[("SELECT * FROM above(2)", "3 | 2 | c | 4")]);
    asked.sql_fails("DROP TYPE mood", "pairs");
    asked.does("DROP TABLE thing CASCADE");
    for gone in ["SELECT * FROM above(1)", "SELECT * FROM one(1)"] {
        asked.query_fails(gone, "does not exist");
    }
    // What only reads it stays.
    asked.agrees(&[("SELECT * FROM nos()", "")]);
    asked.sql_fails(
        "CREATE FUNCTION f() RETURNS SETOF nope LANGUAGE sql AS 'SELECT 1'",
        "type \"nope\" does not exist",
    );
}

#[test]
fn whoever_may_not_see_a_table_is_not_told_of_what_gives_its_rows() {
    let asked = there();
    let held = asked.held();
    let size = Extent::Property(name("size"));
    let of = || Selected::Nodes(name("item"));
    let [none, some, all] = [None, Some(size), Some(Extent::All)].map(|extent| {
        let permit = extent.map(|extent| Permit::new(of(), Right::Select(extent)));
        permit.into_iter().collect::<Allowed>()
    });
    for (text, wanted) in [
        ("SELECT * FROM above(2)", [None, None, Some("3 | 2 | c")]),
        ("SELECT * FROM up(1)", [Some("1"); 3]),
    ] {
        let found = [&none, &some, &all].map(|allowed| {
            let answer = held.seen(allowed, &Text::sql(text), &BTreeMap::new());
            answer.map(|answer| listed(answer.rows()).join(" ; ")).ok()
        });
        assert_eq!(found.each_ref().map(Option::as_deref), wanted, "{text}");
    }
}

#[test]
fn what_gives_rows_is_what_its_bytes_say() {
    let asked = there();
    let catalog = asked.held().catalog();
    let bytes = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
    for end in 0..bytes.len() {
        assert!(Catalog::decode(&bytes[..end]).is_err(), "{end}");
    }
}
