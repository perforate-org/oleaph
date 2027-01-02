//! Functions in PL/pgSQL that give rows, and what changes a part of a variable.

use crate::graph::asked::Asked;

/// A table with three rows, and these functions.
fn there(functions: &[(&str, &str)]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)");
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b'), (3, 2, 'c')");
    for (head, body) in functions {
        asked.does(&format!(
            "CREATE FUNCTION {head} LANGUAGE plpgsql AS $$ {body} $$"
        ));
    }
    asked
}

//= docs/tables.md#functions
//# `RETURN QUERY` gives the rows of a query and `RETURN NEXT` one row, each after those that the
//# function gave before.
#[test]
fn steps_give_one_row_after_another() {
    there(&[
        (
            "above(low INT) RETURNS SETOF item",
            "BEGIN RETURN QUERY SELECT * FROM item WHERE no > low ORDER BY no; END",
        ),
        (
            "said(low INT) RETURNS TABLE (n INT, t TEXT)",
            "BEGIN n := low; RETURN NEXT; t := 'x'; RETURN NEXT; \
             RETURN QUERY SELECT i.no, i.name FROM item i WHERE i.no > low ORDER BY i.no; \
             IF NOT FOUND THEN RETURN QUERY SELECT 0, 'none'; END IF; END",
        ),
        (
            "nos(low INT) RETURNS SETOF INT",
            "BEGIN RETURN NEXT low; IF low > 1 THEN RETURN; END IF; RETURN NEXT 2.6; END",
        ),
        (
            "counted(last INT) RETURNS SETOF INT",
            "BEGIN FOR i IN 1..last LOOP CONTINUE WHEN i = 2; EXIT WHEN i = 5; RETURN NEXT i; \
             END LOOP; RETURN NEXT -1; END",
        ),
        (
            "pairs(last INT) RETURNS TABLE (a INT, b INT)",
            "BEGIN FOR a IN 1..last LOOP FOR b IN 1..a LOOP RETURN NEXT; END LOOP; \
             RETURN QUERY SELECT 0, a; END LOOP; END",
        ),
        (
            "kept(low INT) RETURNS SETOF item",
            "DECLARE r item; BEGIN FOR r IN SELECT * FROM item ORDER BY no LOOP \
             r.name := r.name || low; IF r.no > low THEN RETURN NEXT r; END IF; END LOOP; END",
        ),
        (
            "asking(last INT) RETURNS SETOF TEXT",
            "BEGIN FOR i IN 1..last LOOP \
             RETURN QUERY SELECT name || i FROM item WHERE no >= i ORDER BY no; END LOOP; END",
        ),
        ("none(x INT) RETURNS SETOF INT", "BEGIN END"),
    ])
    .agrees(&[
        ("SELECT * FROM above(1)", "2 | NULL | b ; 3 | 2 | c"),
        ("SELECT name FROM above(0) WHERE no = 3", "c"),
        ("SELECT * FROM said(1)", "1 | NULL ; 1 | x ; 2 | b ; 3 | c"),
        ("SELECT * FROM said(3)", "3 | NULL ; 3 | x ; 0 | none"),
        ("SELECT * FROM nos(1)", "1 ; 3"),
        ("SELECT * FROM nos(5)", "5"),
        (
            "SELECT i.no, n FROM item i, nos(i.no) n ORDER BY 1, 2",
            "1 | 1 ; 1 | 3 ; 2 | 2 ; 3 | 3",
        ),
        ("SELECT * FROM counted(3)", "1 ; 3 ; -1"),
        ("SELECT * FROM counted(9)", "1 ; 3 ; 4 ; -1"),
        ("SELECT * FROM counted(0)", "-1"),
        (
            "SELECT * FROM pairs(2)",
            "1 | 1 ; 0 | 1 ; 2 | 1 ; 2 | 2 ; 0 | 2",
        ),
        ("SELECT * FROM pairs(0)", ""),
        ("SELECT * FROM kept(1)", "2 | NULL | b1 ; 3 | 2 | c1"),
        ("SELECT * FROM asking(2)", "a1 ; b1 ; c1 ; b2 ; c2"),
        ("SELECT * FROM asking(0)", ""),
        ("SELECT count(*) FROM none(1)", "0"),
        ("SELECT no, nos(no) FROM item WHERE no = 1", "1 | 1 ; 1 | 3"),
    ]);
}

#[test]
fn a_function_may_give_one_row_of_a_table() {
    there(&[
        (
            "one(which INT) RETURNS item",
            "DECLARE r item; BEGIN SELECT * INTO r FROM item WHERE no = which; RETURN r; END",
        ),
        ("no_one() RETURNS item", "BEGIN RETURN NULL; END"),
    ])
    .agrees(&[
        ("SELECT * FROM one(3)", "3 | 2 | c"),
        ("SELECT name FROM one(2)", "b"),
        ("SELECT * FROM no_one()", "NULL | NULL | NULL"),
    ]);
}

//= docs/tables.md#functions
//# Where the function raises an error, it gives no row before that.
#[test]
fn what_is_raised_comes_before_any_row() {
    let asked = there(&[
        (
            "late(a INT) RETURNS SETOF INT",
            "BEGIN RETURN NEXT 1; IF a > 1 THEN RAISE EXCEPTION 'no %', a; END IF; END",
        ),
        (
            "within(a INT) RETURNS SETOF INT",
            "BEGIN FOR i IN 1..3 LOOP RETURN NEXT 6 / (i - a); END LOOP; END",
        ),
        (
            "caught(a INT) RETURNS SETOF INT",
            "DECLARE n INT := 1; BEGIN RETURN NEXT n; BEGIN n := 1 / a; \
             EXCEPTION WHEN division_by_zero THEN RETURN NEXT 0; END; RETURN NEXT n + 1; END",
        ),
    ]);
    asked.agrees(&[
        ("SELECT * FROM late(1)", "1"),
        ("SELECT * FROM within(0)", "6 ; 3 ; 2"),
        ("SELECT * FROM caught(1)", "1 ; 2"),
        ("SELECT * FROM caught(0)", "1 ; 0 ; 2"),
    ]);
    asked.query_fails("SELECT * FROM late(2)", "no 2");
    asked.query_fails("SELECT * FROM late(2) LIMIT 1", "no 2");
    asked.query_fails("SELECT * FROM within(2)", "division by zero");
}

//= docs/tables.md#functions
//# `a[2] := 5` changes an entry of an array or a field of a document, and `who.age := 5` a column of
//# a row.
#[test]
fn a_part_of_a_variable_is_given_a_value() {
    there(&[
        (
            "parts(a INT) RETURNS TEXT",
            "DECLARE b INT[] := '{1,2,3}'; BEGIN b[2] := a; b[a] := 2.6; b[1:1] := '{9}'; \
             RETURN b::text; END",
        ),
        (
            "filled(a INT) RETURNS TEXT",
            "DECLARE b INT[]; BEGIN FOR i IN 1..a LOOP b[i] := i * i; END LOOP; \
             b[1] := b[a]; RETURN b::text; END",
        ),
        (
            "sieve(most INT) RETURNS SETOF INT",
            "DECLARE b BOOL[] := '{}'; j INT; BEGIN b[1] := true; \
             FOR i IN 2..most LOOP CONTINUE WHEN b[i]; RETURN NEXT i; j := i * i; \
             WHILE j <= most LOOP b[j] := true; j := j + i; END LOOP; END LOOP; END",
        ),
        (
            "document(a INT) RETURNS TEXT",
            "DECLARE j JSONB := '{\"a\": 1}'; BEGIN j['b'] := a; j['c']['d'] := '\"x\"'; \
             RETURN j::text; END",
        ),
        (
            "recorded(a INT) RETURNS TEXT",
            "DECLARE r RECORD; BEGIN SELECT no, name INTO r FROM item WHERE no = a; \
             r.no := 2.6; FOR i IN 1..a LOOP r.no := r.no * 2; r.name := r.name || i; END LOOP; \
             RETURN r.no || r.name; END",
        ),
        (
            "doubled(a INT) RETURNS INT",
            "DECLARE r RECORD; n INT := 0; BEGIN FOR r IN SELECT no FROM item LOOP \
             FOR i IN 1..a LOOP r.no := r.no * 2; END LOOP; n := n + r.no; END LOOP; \
             RETURN n; END",
        ),
    ])
    .agrees(&[
        ("SELECT parts(3)", "{9,3,3}"),
        ("SELECT parts(1)", "{9,1,3}"),
        ("SELECT parts(5)", "{9,5,3,NULL,3}"),
        ("SELECT filled(4)", "{16,4,9,16}"),
        (
            "SELECT * FROM sieve(30)",
            "2 ; 3 ; 5 ; 7 ; 11 ; 13 ; 17 ; 19 ; 23 ; 29",
        ),
        (
            "SELECT document(7)",
            "{\"a\": 1, \"b\": 7, \"c\": {\"d\": \"x\"}}",
        ),
        (
            "SELECT recorded(no) FROM item ORDER BY no",
            "6a1 ; 12b12 ; 24c123",
        ),
        ("SELECT doubled(0), doubled(3)", "6 | 48"),
    ]);
}

#[test]
fn an_array_grows_in_a_loop_where_it_is() {
    there(&[
        (
            "long(a INT) RETURNS BIGINT",
            "DECLARE b INT[]; c INT[] := '{}'; BEGIN FOR i IN 1..a LOOP \
             b := b || i; c := array_append(c, i); c[1] := i; \
             IF i % 2 = 0 THEN b := b || ARRAY[0, i]; END IF; END LOOP; \
             RETURN cardinality(b) * 1000000::bigint + cardinality(c) + c[1]; END",
        ),
        (
            "given(a INT) RETURNS SETOF INT",
            "BEGIN FOR i IN 1..a LOOP RETURN NEXT i; END LOOP; END",
        ),
        // What is read later is not taken from where it is.
        (
            "kept(a INT) RETURNS TEXT",
            "DECLARE b INT[] := '{}'; c INT[]; BEGIN FOR i IN 1..a LOOP \
             c := b || i; b := c || b; END LOOP; RETURN b::text || c::text; END",
        ),
    ])
    .agrees(&[
        ("SELECT long(4)", "8000008"),
        ("SELECT long(20000)", "40000040000"),
        (
            "SELECT count(*), sum(g) FROM given(20000) g",
            "20000 | 200010000",
        ),
        ("SELECT kept(2)", "{1,2,1}{1,2}"),
    ]);
}

#[test]
fn rows_have_to_be_those_that_the_function_says() {
    let mut asked = there(&[]);
    for (head, body, why) in [
        (
            "f() RETURNS SETOF INT",
            "BEGIN RETURN QUERY SELECT name FROM item; END",
            "structure of query does not match function result type",
        ),
        (
            "f() RETURNS INT",
            "BEGIN RETURN NEXT 1; END",
            "cannot use RETURN NEXT in a non-SETOF function",
        ),
        (
            "f() RETURNS SETOF INT",
            "BEGIN RETURN 1; END",
            "RETURN cannot have a parameter in function returning set",
        ),
    ] {
        let text = format!("CREATE FUNCTION {head} LANGUAGE plpgsql AS $$ {body} $$");
        asked.sql_fails(&text, why);
    }
}
