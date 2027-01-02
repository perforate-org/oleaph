//! Functions that are written in PL/pgSQL.

use std::collections::BTreeMap;

use oleaph_gql::{Allowed, Catalog, Extent, Permit, Right, Selected, Text};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

/// Some functions, and a table with three rows.
fn there() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)",
        "CREATE FUNCTION grown(a INT) RETURNS INT LANGUAGE plpgsql IMMUTABLE AS $$ \
         DECLARE x INT := a + 1; y INT; \
         BEGIN \
           y := x * 2; \
           IF y > 5 THEN RETURN y; ELSIF y = 4 THEN x := 100; END IF; \
           RETURN x; \
         END $$",
        "CREATE FUNCTION sized(which INT) RETURNS TEXT LANGUAGE plpgsql STABLE AS $$ \
         DECLARE s INT; called TEXT; \
         BEGIN \
           SELECT size, name INTO s, called FROM item WHERE no = which; \
           IF NOT FOUND THEN RETURN 'none'; END IF; \
           IF s IS NULL THEN RETURN called || ' of no size'; END IF; \
           RETURN called || ' of ' || s; \
         END $$",
        "CREATE FUNCTION part(a INT, b INT) RETURNS INT LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF b = 0 THEN \
             RAISE EXCEPTION 'no part of % is %', a, b USING HINT = 'say another'; \
           END IF; \
           RETURN a / b; \
         END $$",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b'), (3, 30, 'c')");
    asked
}

//= docs/tables.md#functions
//# A function in PL/pgSQL gives what its steps come to, one after another.
#[test]
fn a_call_is_what_the_steps_come_to() {
    there().agrees(&[
        ("SELECT grown(0), grown(1), grown(2)", "1 | 100 | 6"),
        (
            "SELECT no, grown(no), sized(no) FROM item ORDER BY no",
            "1 | 100 | a of 10 ; 2 | 6 | b of no size ; 3 | 8 | c of 30",
        ),
        ("SELECT sized(7)", "none"),
        ("SELECT no FROM item WHERE grown(no) = 8", "3"),
        ("SELECT sum(grown(size)) FROM item", "84"),
    ]);
}

#[test]
fn a_variable_is_what_was_declared_last_and_takes_what_fits() {
    let mut asked = there();
    for text in [
        "CREATE FUNCTION own(a INT) RETURNS INT LANGUAGE plpgsql AS $$ \
         DECLARE a INT := 7; BEGIN RETURN a; END $$",
        "CREATE FUNCTION short(a TEXT) RETURNS TEXT LANGUAGE plpgsql AS $$ \
         DECLARE s VARCHAR(3); BEGIN s := a; RETURN s || '.'; END $$",
    ] {
        asked.does(text);
    }
    asked.agrees(&[(
        "SELECT own(1), short('ab'), short('ab   ')",
        "7 | ab. | ab .",
    )]);
    let why = "value too long for type character varying(3)";
    asked.query_fails("SELECT short('ab c')", why);
}

//= docs/tables.md#functions
//# What one raises fails the statement, with the message that it says.
#[test]
fn what_a_function_raises_fails_the_statement_where_it_is_reached() {
    let mut asked = there();
    asked.agrees(&[
        ("SELECT part(7, 2)", "3"),
        (
            "SELECT CASE WHEN no = 0 THEN part(1, no) ELSE no END FROM item WHERE no = 1",
            "1",
        ),
    ]);
    asked.query_fails("SELECT part(7, 0)", "no part of 7 is 0");
    asked.query_fails("SELECT part(no, no - 2) FROM item", "no part of 2 is 0");
    asked.change_fails(
        "UPDATE item SET size = part(size, no - 1)",
        "no part of 10 is 0",
    );
    asked.agrees(&[("SELECT sum(size) FROM item", "40")]);
}

#[test]
fn a_function_in_steps_is_refused_when_it_is_declared() {
    let mut asked = there();
    let of = |steps: &str| {
        format!("CREATE FUNCTION odd(a INT) RETURNS INT LANGUAGE plpgsql AS $$ {steps} $$")
    };
    for (steps, why) in [
        (
            "BEGIN x := 1; RETURN 1; END",
            "\"x\" is not a known variable",
        ),
        (
            "DECLARE c CONSTANT INT := 1; BEGIN c := 2; RETURN c; END",
            "variable \"c\" is declared CONSTANT",
        ),
        (
            "BEGIN RETURN (SELECT max(no) FROM nowhere); END",
            "there is no table called nowhere",
        ),
        (
            "BEGIN RETURN (SELECT max(nothing) FROM item); END",
            "column \"nothing\" does not exist",
        ),
        (
            "BEGIN RETURN never(a); END",
            "function never(integer) does not exist",
        ),
        (
            "BEGIN RETURN (SELECT count(*) FROM pg_class, item); END",
            "asks the system beside its tables",
        ),
    ] {
        asked.sql_fails(&of(steps), why);
    }
}

#[test]
fn a_function_in_steps_calls_others_and_itself_is_called() {
    let mut asked = there();
    for text in [
        "CREATE FUNCTION most() RETURNS INT LANGUAGE sql AS 'SELECT max(size) FROM item'",
        "CREATE FUNCTION over_most(a INT) RETURNS INT LANGUAGE plpgsql AS $$ \
         DECLARE m INT := most(); BEGIN RETURN grown(a) + m; END $$",
        "CREATE TABLE box (no INT PRIMARY KEY, a INT DEFAULT grown(4), \
         g INT GENERATED ALWAYS AS (grown(no)) STORED, CHECK (grown(no) < 50))",
        "CREATE VIEW boxes AS SELECT no, over_most(no) AS more FROM box",
    ] {
        asked.does(text);
    }
    asked.changes("INSERT INTO box (no) VALUES (2)");
    asked.change_fails(
        "INSERT INTO box (no) VALUES (1)",
        "does not meet box_no_check",
    );
    asked.agrees(&[
        ("SELECT * FROM box", "2 | 10 | 6"),
        ("SELECT * FROM boxes", "2 | 36"),
    ]);
    asked.sql_fails(
        "DROP FUNCTION grown",
        "something that is there calls the function",
    );
}

#[test]
fn whoever_may_not_see_what_the_steps_read_has_no_such_function() {
    let asked = there();
    let of = || Selected::Nodes(name("item"));
    let size = Extent::Property(name("size"));
    let [none, some, all] = [None, Some(size), Some(Extent::All)].map(|extent| {
        let permit = extent.map(|extent| Permit::new(of(), Right::Select(extent)));
        permit.into_iter().collect::<Allowed>()
    });
    for (text, wanted) in [
        ("SELECT grown(2)", [Some("6"); 3]),
        ("SELECT sized(1)", [None, None, Some("a of 10")]),
    ] {
        let found = [&none, &some, &all].map(|allowed| {
            let held = asked.held();
            let answer = held.seen(allowed, &Text::sql(text), &BTreeMap::new());
            answer.map(|answer| listed(answer.rows()).join(" ; ")).ok()
        });
        assert_eq!(found.each_ref().map(Option::as_deref), wanted, "{text}");
    }
}

#[test]
fn steps_are_what_their_bytes_say() {
    let asked = there();
    let catalog = asked.held().catalog();
    let bytes = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
    for end in 0..bytes.len() {
        assert!(Catalog::decode(&bytes[..end]).is_err(), "{end}");
    }
}
