//! Functions that are written in SQL.

mod rows;

use std::collections::BTreeMap;

use oleaph_codec::Reader;
use oleaph_gql::{Allowed, Catalog, Extent, Lending, Lent, Permit, Right, Selected, Text, lending};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

const PLUS: &str = "CREATE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
                    IMMUTABLE AS 'SELECT a + b'";

/// Some functions, and a table with two rows.
fn there() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)",
        PLUS,
        "CREATE FUNCTION plus(a TEXT) RETURNS TEXT LANGUAGE sql AS $$ SELECT a || '+' $$",
        "CREATE FUNCTION most() RETURNS INT LANGUAGE sql STABLE AS 'SELECT max(size) FROM item'",
        "CREATE FUNCTION twice(a INT) RETURNS INT RETURN plus(a, a)",
        "CREATE FUNCTION known(a INT) RETURNS TEXT LANGUAGE sql STRICT AS 'SELECT ''yes'''",
        "CREATE FUNCTION called(which INT) RETURNS TEXT LANGUAGE sql \
         AS 'SELECT name FROM item WHERE no = which'",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b')");
    asked
}

//= docs/tables.md#functions
//# A function is called wherever an expression may be, and does what its query says.
#[test]
fn a_call_is_what_the_query_of_the_function_says() {
    there().agrees(&[
        (
            "SELECT plus(1, 2), plus(1), plus(b => 5, a => 1)",
            "3 | 2 | 6",
        ),
        ("SELECT plus('x')", "x+"),
        ("SELECT most()", "10"),
        (
            "SELECT no, twice(size) FROM item ORDER BY no",
            "1 | 20 ; 2 | NULL",
        ),
        (
            "SELECT no, known(size) FROM item ORDER BY no",
            "1 | yes ; 2 | NULL",
        ),
        ("SELECT no FROM item WHERE plus(no) = 2", "1"),
        ("SELECT called(no) FROM item ORDER BY 1 DESC", "b ; a"),
        ("SELECT called(7)", "NULL"),
        ("SELECT sum(plus(no, no)) FROM item", "6"),
        ("SELECT public.plus(4)", "5"),
    ]);
}

#[test]
fn whatever_a_table_says_may_call_functions() {
    let mut asked = there();
    for text in [
        "CREATE TABLE box (no INT PRIMARY KEY, a INT DEFAULT plus(2, 3), \
         g INT GENERATED ALWAYS AS (plus(a)) STORED, CHECK (plus(a) < 100))",
        "CREATE INDEX by_twice ON box (twice(a))",
        "CREATE VIEW boxes AS SELECT no, plus(a) AS more, most() AS most FROM box",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO box (no) VALUES (1)");
    asked.changes("INSERT INTO box (no, a) VALUES (2, most())");
    asked.change_fails(
        "INSERT INTO box VALUES (3, 99)",
        "does not meet box_a_check",
    );
    asked.changes("UPDATE box SET a = plus(a) WHERE twice(a) = 20");
    asked.agrees(&[
        ("SELECT * FROM box ORDER BY no", "1 | 5 | 6 ; 2 | 11 | 12"),
        (
            "SELECT * FROM boxes ORDER BY no",
            "1 | 6 | 10 ; 2 | 12 | 10",
        ),
        ("SELECT no FROM box WHERE twice(a) = 22", "2"),
    ]);
    // What takes its place does what it says from then on.
    asked.does(
        "CREATE OR REPLACE FUNCTION most() RETURNS INT LANGUAGE sql \
         AS 'SELECT min(no) FROM item'",
    );
    asked.agrees(&[("SELECT most FROM boxes WHERE no = 1", "1")]);
}

#[test]
fn what_a_function_reads_is_read_when_it_is_called() {
    let mut asked = there();
    asked.does("DROP TABLE item");
    asked.agrees(&[("SELECT most(), plus(1)", "NULL | 2")]);
    asked.does("CREATE TABLE item (no INT PRIMARY KEY, size INT)");
    asked.changes("INSERT INTO item VALUES (1, 4)");
    asked.agrees(&[("SELECT most()", "4")]);
}

#[test]
fn a_function_is_declared_once() {
    let mut asked = there();
    for (text, why) in [
        (
            PLUS,
            "function \"plus\" already exists with same argument types",
        ),
        (
            "CREATE OR REPLACE FUNCTION plus(c INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
             AS 'SELECT 1'",
            "cannot change name of input parameter \"a\"",
        ),
        (
            "CREATE OR REPLACE FUNCTION plus(a INT, b INT) RETURNS INT LANGUAGE sql AS 'SELECT 1'",
            "cannot remove parameter defaults from existing function",
        ),
        (
            "CREATE OR REPLACE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS TEXT LANGUAGE sql \
             AS 'SELECT ''a'''",
            "cannot change return type of existing function",
        ),
        (
            "CREATE OR REPLACE FUNCTION twice(a INT) RETURNS INT LANGUAGE sql \
             AS 'SELECT twice(a - 1)'",
            "",
        ),
        (
            "CREATE OR REPLACE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
             AS 'SELECT twice(a)'",
            "",
        ),
        (
            "CREATE FUNCTION bad() RETURNS INT LANGUAGE sql AS 'SELECT x FROM item'",
            "x",
        ),
        (
            "CREATE FUNCTION bad() RETURNS INT LANGUAGE sql AS 'SELECT true'",
            "return type mismatch",
        ),
        (
            "CREATE FUNCTION bad() RETURNS BIGINT LANGUAGE sql \
             AS 'SELECT relpages::bigint FROM pg_class LIMIT 1'",
            "pg_class",
        ),
    ] {
        asked.sql_fails(text, why);
    }
    asked.does(
        "CREATE OR REPLACE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
         AS 'SELECT a + b + 100'",
    );
    asked.does("CREATE FUNCTION plus(INT, INT, INT) RETURNS INT LANGUAGE sql AS 'SELECT $3'");
    asked.agrees(&[("SELECT plus(1), twice(1), plus(1, 2, 3)", "102 | 102 | 3")]);
}

#[test]
fn a_new_function_takes_no_call_over() {
    let mut asked = there();
    asked.does("CREATE VIEW sizes AS SELECT plus(size) AS more FROM item");
    asked.sql_fails(
        "CREATE FUNCTION plus(a INT) RETURNS INT LANGUAGE sql AS 'SELECT 0'",
        "would call from then on",
    );
    asked.does("DROP VIEW sizes");
    asked.does("CREATE FUNCTION plus(a INT) RETURNS INT LANGUAGE sql AS 'SELECT 0'");
    // Nothing tells which one is meant.
    asked.query_fails("SELECT plus(1)", "function plus(integer) is not unique");
    asked.agrees(&[("SELECT plus(1, 2)", "3")]);
}

#[test]
fn a_function_goes_by_its_name_or_with_what_it_takes() {
    let mut asked = there();
    for (text, why) in [
        ("DROP FUNCTION plus", "function name \"plus\" is not unique"),
        ("DROP FUNCTION gone", "gone"),
        (
            "DROP FUNCTION plus(INT)",
            "function plus(integer) does not exist",
        ),
        ("DROP FUNCTION IF EXISTS plus", "is not unique"),
        (
            "DROP FUNCTION plus(TEXT), gone()",
            "function gone() does not exist",
        ),
    ] {
        asked.sql_fails(text, why);
    }
    asked.does("DROP FUNCTION IF EXISTS gone, plus(INT)");
    asked.does("DROP FUNCTION plus(TEXT), most");
    asked.query_fails("SELECT plus('x')", "");
    asked.agrees(&[("SELECT plus(1)", "2")]);
    // What a function calls is looked for when that is called.
    asked.does("DROP FUNCTION plus");
    asked.query_fails("SELECT twice(1)", "plus");
}

//= docs/tables.md#functions
//# A function that something calls stays.
#[test]
fn a_function_that_something_calls_stays_or_takes_that_along() {
    let mut asked = there();
    for text in [
        "CREATE TABLE box (no INT PRIMARY KEY, a INT DEFAULT plus(2, 3), b INT, \
         g INT GENERATED ALWAYS AS (plus(b)) STORED, CHECK (plus(a) < 100))",
        "CREATE INDEX by_plus ON box (plus(b, 7))",
        "CREATE VIEW boxes AS SELECT no, plus(a) AS more FROM box",
        "CREATE VIEW few AS SELECT more FROM boxes",
        "CREATE VIEW others AS SELECT no FROM box",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO box (no, b) VALUES (1, 1)");
    asked.sql_fails("DROP FUNCTION plus(INT, INT)", "");
    asked.does("DROP FUNCTION plus(TEXT)");
    asked.does("DROP FUNCTION plus CASCADE");
    asked.query_fails("SELECT * FROM boxes", "boxes");
    asked.query_fails("SELECT * FROM few", "few");
    asked.query_fails("SELECT g FROM box", "g");
    asked.agrees(&[
        ("SELECT * FROM others", "1"),
        ("SELECT * FROM box", "1 | 5 | 1"),
    ]);
    asked.changes("INSERT INTO box VALUES (2, 500)");
    asked.changes("INSERT INTO box (no) VALUES (3)");
    asked.agrees(&[(
        "SELECT * FROM box WHERE no > 1 ORDER BY no",
        "2 | 500 | NULL ; 3 | NULL | NULL",
    )]);
    let indexes = asked.held().catalog().indexes().iter();
    assert!(
        indexes
            .into_iter()
            .all(|(_, index)| index.name().as_str() != "by_plus")
    );
}

#[test]
fn a_type_or_a_schema_takes_its_functions_along() {
    let mut asked = Asked::default();
    for text in [
        "CREATE TYPE mood AS ENUM ('sad', 'ok')",
        "CREATE SCHEMA shop",
        "CREATE FUNCTION best() RETURNS mood LANGUAGE sql AS $$ SELECT 'ok'::mood $$",
        "CREATE FUNCTION same(a mood DEFAULT 'sad') RETURNS mood LANGUAGE sql AS 'SELECT a'",
        "CREATE FUNCTION shop.one() RETURNS INT LANGUAGE sql AS 'SELECT 1'",
        "CREATE FUNCTION plain() RETURNS INT LANGUAGE sql AS 'SELECT shop.one()'",
    ] {
        asked.does(text);
    }
    asked.agrees(&[(
        "SELECT best(), same(), same('ok'), shop.one(), plain()",
        "ok | sad | ok | 1 | 1",
    )]);
    asked.query_fails("SELECT one()", "one");
    asked.sql_fails("DROP TYPE mood", "");
    asked.sql_fails("DROP SCHEMA shop", "");
    asked.does("ALTER SCHEMA shop RENAME TO store");
    asked.agrees(&[("SELECT store.one()", "1")]);
    asked.does("DROP TYPE mood CASCADE");
    asked.does("DROP SCHEMA store CASCADE");
    let functions = asked.held().catalog().functions();
    let left: Vec<_> = functions.map(|(callee, _)| callee.to_string()).collect();
    assert_eq!(left, ["plain()"]);
}

#[test]
fn a_function_is_there_at_once_where_it_was_made() {
    let mut asked = there();
    let told = asked.told_together(&[
        "CREATE FUNCTION half(a INT) RETURNS INT LANGUAGE sql AS 'SELECT a / 2'",
        "SELECT half(9)",
        "DROP FUNCTION most",
        "CREATE FUNCTION most() RETURNS TEXT LANGUAGE sql AS 'SELECT max(name) FROM item'",
        "SELECT most()",
    ]);
    let told: Vec<_> = told.iter().map(|rows| listed(rows)).collect();
    assert_eq!(told, [["4"], ["b"]]);
}

//= docs/tables.md#functions
//# A function opens nothing up: whoever calls it needs the
//# permissions that the tables ask for.
#[test]
fn whoever_may_not_see_what_a_function_reads_has_no_such_function() {
    let mut asked = there();
    for text in [
        "CREATE TYPE mood AS ENUM ('ok')",
        "CREATE FUNCTION best() RETURNS mood LANGUAGE sql AS $$ SELECT 'ok'::mood $$",
        "CREATE FUNCTION more() RETURNS INT LANGUAGE sql AS 'SELECT most() + 1'",
        "CREATE VIEW mosts AS SELECT more() AS n",
        "CREATE VIEW plain AS SELECT twice(2) AS n, best() AS m",
    ] {
        asked.does(text);
    }
    let held = asked.held();
    let size = Extent::Property(name("size"));
    let of = || Selected::Nodes(name("item"));
    let [none, some, all] = [None, Some(size), Some(Extent::All)].map(|extent| {
        let permit = extent.map(|extent| Permit::new(of(), Right::Select(extent)));
        permit.into_iter().collect::<Allowed>()
    });
    let told = |allowed: &Allowed, text: &str| {
        let answer = held.seen(allowed, &Text::sql(text), &BTreeMap::new());
        answer.map(|answer| listed(answer.rows()).join(" ; ")).ok()
    };
    for (text, wanted) in [
        ("SELECT twice(4), best()", [Some("8 | ok"); 3]),
        ("SELECT * FROM plain", [Some("4 | ok"); 3]),
        ("SELECT most()", [None, Some("10"), Some("10")]),
        ("SELECT more()", [None, Some("11"), Some("11")]),
        ("SELECT * FROM mosts", [None, Some("11"), Some("11")]),
        ("SELECT called(2)", [None, None, Some("b")]),
    ] {
        let found = [&none, &some, &all].map(|allowed| told(allowed, text));
        assert_eq!(found.each_ref().map(Option::as_deref), wanted, "{text}");
    }
}

#[test]
fn functions_are_what_their_bytes_say() {
    let mut asked = there();
    asked.does("CREATE TYPE mood AS ENUM ('ok')");
    asked.does("CREATE FUNCTION same(mood) RETURNS mood LANGUAGE sql AS 'SELECT $1'");
    let catalog = asked.held().catalog();
    let bytes = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
    for end in 0..bytes.len() {
        assert!(Catalog::decode(&bytes[..end]).is_err(), "{end}");
    }
}

#[test]
fn a_domain_may_call_functions_and_goes_without_its_rule_when_they_go() {
    let mut asked = there();
    for text in [
        "CREATE DOMAIN small AS INT CHECK (plus(VALUE) < 10)",
        "CREATE DOMAIN tiny AS small CHECK (plus(VALUE, 1) < 5) CHECK (VALUE > -9)",
        "CREATE DOMAIN nine AS INT DEFAULT plus(4, 5)",
        "CREATE FUNCTION made(a INT) RETURNS INT LANGUAGE sql AS 'SELECT a::tiny + 1'",
        "CREATE TABLE box (no INT PRIMARY KEY, a tiny, n nine)",
    ] {
        asked.does(text);
    }
    asked.agrees(&[("SELECT 3::small, 3::tiny, made(3)", "3 | 3 | 4")]);
    for wrong in ["SELECT 9::small", "SELECT 4::tiny", "SELECT made(4)"] {
        asked.query_fails(wrong, "");
    }
    asked.changes("INSERT INTO box VALUES (1, 3)");
    asked.sql_fails("DROP FUNCTION plus(INT, INT)", "");
    // Nothing that is there calls this one, whose name says no more.
    asked.does("DROP FUNCTION plus(TEXT)");
    asked.does("DROP FUNCTION plus CASCADE");
    asked.agrees(&[
        ("SELECT 9::small, 9::tiny, made(9)", "9 | 9 | 10"),
        ("SELECT * FROM box", "1 | 3"),
    ]);
    asked.query_fails("SELECT (-9)::tiny", "");
    asked.changes("INSERT INTO box (no, a) VALUES (2, 400)");
    asked.query_fails("SELECT 1::nine", "nine");
}

#[test]
fn nothing_goes_from_a_schema_that_there_is_none_of() {
    let mut asked = there();
    for sort in [
        "TABLE", "VIEW", "INDEX", "SEQUENCE", "TYPE", "DOMAIN", "FUNCTION",
    ] {
        asked.sql_fails(&format!("DROP {sort} gone.item"), "no schema called gone");
        asked.does(&format!("DROP {sort} IF EXISTS gone.item"));
    }
}

/// A catalog with a function that calls another, a type and a domain in a schema, and
/// more than what a text may ask for.
fn lender() -> Asked {
    let mut asked = there();
    for text in [
        "CREATE SCHEMA shop",
        "CREATE TYPE shop.mood AS ENUM ('ok', 'sad')",
        "CREATE DOMAIN small AS INT CHECK (plus(VALUE) < 10)",
        "CREATE FUNCTION shop.sadder(a shop.mood) RETURNS shop.mood LANGUAGE sql \
         AS $$ SELECT 'sad'::shop.mood $$",
        "CREATE TYPE other AS ENUM ('x')",
    ] {
        asked.does(text);
    }
    asked
}

fn lent(asked: &Asked, text: &str) -> Lending {
    lending(&Text::sql(text), asked.held().catalog()).unwrap()
}

#[test]
fn what_is_lent_is_what_a_text_calls_and_names() {
    let lender = lender();
    let Lending::Whole(all) = lent(
        &lender,
        "SELECT twice(3), shop.sadder('ok'), most(), 3::small",
    ) else {
        panic!("each of them is there");
    };
    assert!(!all.is_empty());
    let sources: Vec<_> = all.sources().into_iter().map(ToString::to_string).collect();
    assert_eq!(sources, ["item"]);

    let mut asked = Asked::default();
    asked.does("CREATE TABLE own (no INT PRIMARY KEY)");
    asked.does("CREATE FUNCTION twice(a INT) RETURNS INT RETURN a");
    asked.does("CREATE FUNCTION mine() RETURNS INT RETURN 7");
    asked.changes("INSERT INTO own VALUES (4)");
    let held = asked.held().catalog();
    let taken = all.taken_by(held);
    assert!(taken.version() > held.version());
    assert_eq!(all.taken_by(&taken), taken, "nothing is left to take");
    let functions: Vec<_> = taken.functions().map(|(one, _)| one.to_string()).collect();
    assert_eq!(
        functions,
        [
            "mine()",
            "most()",
            "plus(integer,integer)",
            "plus(text)",
            "shop.sadder(shop.mood)",
            "twice(integer)",
        ]
    );
    let schemas: Vec<_> = taken.schemas().map(|(name, _)| name.to_string()).collect();
    assert_eq!(schemas, ["shop"]);
    // As it is for others, whose bytes these are.
    assert_eq!(
        Catalog::decode(&taken.encode().unwrap()).as_ref(),
        Ok(&taken)
    );

    let told = |text: &Text| {
        let answer = asked
            .held()
            .seen(&Allowed::default(), text, &BTreeMap::new());
        answer.map(|answer| listed(answer.rows()).join(" ; "))
    };
    let text = Text::sql("SELECT twice(4), shop.sadder('ok'), 8::small");
    assert!(told(&text).is_err(), "there is no such type");
    assert_eq!(told(&text.borrowing(all)).unwrap(), "8 | sad | 8");
}

#[test]
fn what_a_text_calls_and_is_not_there_may_be_told_by_a_newer_catalog() {
    let lender = lender();
    let nothing = |lending: Lending| match lending {
        Lending::Whole(lent) => Some(lent.is_empty()),
        Lending::Part(_) => None,
    };
    for text in ["SELECT abs(1)", "SELECT no", "SELEC"] {
        assert_eq!(nothing(lent(&lender, text)), Some(true), "{text}");
    }
    for text in ["SELECT 'x'::other", "SELECT 1::small", "SELECT plus(1)"] {
        assert_eq!(nothing(lent(&lender, text)), Some(false), "{text}");
    }
    let Lending::Part(part) = lent(&lender, "SELECT nope(1), plus(1)") else {
        panic!("one of them is not there");
    };
    assert!(!part.is_empty());
}

#[test]
fn a_text_keeps_what_is_lent_to_it() {
    let lender = lender();
    let text = Text::sql("SELECT twice(3)");
    let (Lending::Whole(all) | Lending::Part(all)) = lent(&lender, text.as_str());
    let (Lending::Whole(other) | Lending::Part(other)) = lent(&lender, "SELECT most()");
    assert_eq!(text, text.clone().borrowing(Lent::default()));
    let borrowed = text.clone().borrowing(all.clone());
    assert_ne!(borrowed, text);
    assert_ne!(borrowed, text.borrowing(other.clone()));
    assert_ne!(all, other);
    assert_eq!(all.cmp(&other), other.cmp(&all).reverse());
    let mut bytes = Vec::new();
    borrowed.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Text::decode(&mut reader), Ok(borrowed));
    reader.finish().unwrap();
    for end in 0..bytes.len() {
        let read = Text::decode(&mut Reader::new(&bytes[..end]));
        assert!(read.is_err(), "{end}");
    }
}
