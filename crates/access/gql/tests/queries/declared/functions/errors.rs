//! What functions in PL/pgSQL do about errors: `EXCEPTION`, and what they ask of one.

use crate::graph::asked::Asked;

/// A table, and the function `f(a INT) RETURNS TEXT` that does what each of these says, called `f0`
/// and so on.
fn there(bodies: &[&str]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)");
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b'), (3, 30, 'c')");
    asked.does("CREATE DOMAIN small AS INT CHECK (VALUE < 5) NOT NULL");
    asked.does(
        "CREATE FUNCTION below(s INT) RETURNS INT LANGUAGE plpgsql AS $$ BEGIN \
           IF s > 20 THEN RAISE EXCEPTION 'too large: %', s USING HINT = 'less', DETAIL = 'more', \
             ERRCODE = 'AB123'; END IF; RETURN s; END $$",
    );
    for (nth, body) in bodies.iter().enumerate() {
        asked.does(&format!(
            "CREATE FUNCTION f{nth}(a INT) RETURNS TEXT LANGUAGE plpgsql AS $$ {body} $$"
        ));
    }
    asked
}

//= docs/tables.md#functions
//# Where a step between `BEGIN` and `EXCEPTION` fails, the first `WHEN` that names the error says what
//# to do instead.
#[test]
fn the_first_that_names_an_error_says_what_to_do() {
    let mut asked = there(&[
        "BEGIN RETURN 12 / a; EXCEPTION WHEN division_by_zero THEN RETURN 'none'; END",
        "BEGIN RETURN below(a * 10) / (a - 1); EXCEPTION WHEN SQLSTATE 'AB123' THEN RETURN 'own'; \
         WHEN data_exception THEN RETURN 'data'; WHEN others THEN RETURN 'other'; END",
        "BEGIN IF a = 1 THEN RAISE EXCEPTION 'one'; ELSIF a = 2 THEN RAISE unique_violation; END IF; \
         RETURN a::small; EXCEPTION WHEN raise_exception THEN RETURN SQLERRM; \
         WHEN integrity_constraint_violation THEN RETURN SQLSTATE || ' ' || SQLERRM; END",
        "BEGIN ASSERT a > 1, 'few'; RETURN 'many'; EXCEPTION WHEN others THEN RETURN 'never'; END",
        "BEGIN ASSERT a > 1, 'few'; RETURN 'many'; EXCEPTION WHEN assert_failure THEN \
         RETURN SQLERRM; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(3), f0(0)", "4 | none"),
        ("SELECT f1(2), f1(1), f1(3)", "20 | data | own"),
        (
            "SELECT f2(1), f2(2), f2(4)",
            "one | 23505 unique_violation | 4",
        ),
        (
            "SELECT f2(7)",
            "23514 value for domain small violates check constraint \"small_check\"",
        ),
        (
            "SELECT f2(NULL)",
            "23502 domain small does not allow null values",
        ),
        ("SELECT f3(2), f4(1)", "many | few"),
    ]);
    asked.query_fails("SELECT f3(1)", "few");
}

//= docs/tables.md#functions
//# Variables keep what they had by then.
#[test]
fn variables_keep_what_they_had() {
    let asked = there(&[
        "DECLARE x INT := 1; y INT := 1; BEGIN x := 2; y := x / a; x := 3; RETURN x + y; \
         EXCEPTION WHEN others THEN RETURN x || ' ' || y; END",
        "DECLARE x INT := 0; BEGIN FOR i IN 1..3 LOOP x := x + 12 / (a - i); END LOOP; \
         RETURN x; EXCEPTION WHEN others THEN RETURN 'at ' || x; END",
        "DECLARE x INT := 0; BEGIN FOR i IN 1..3 LOOP BEGIN x := x + 12 / (a - i); \
         EXCEPTION WHEN others THEN x := x + 100; CONTINUE; END; x := x + 1; END LOOP; RETURN x; END",
        "DECLARE r RECORD; s TEXT := ''; BEGIN FOR r IN SELECT no, size FROM item ORDER BY no LOOP \
         BEGIN s := s || r.size / (r.no - a); EXCEPTION WHEN others THEN s := s || '!'; END; \
         s := coalesce(s, '') || ';'; END LOOP; RETURN s; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(1), f0(0)", "5 | 2 1"),
        ("SELECT f1(4), f1(3)", "22 | at 18"),
        ("SELECT f2(4), f2(2)", "25 | 102"),
        ("SELECT f3(0), f3(3)", ";10; | ;!;"),
    ]);
}

//= docs/tables.md#functions
//# The error says what it is by `SQLSTATE`,
//# `SQLERRM` and `GET STACKED DIAGNOSTICS`, and `RAISE` alone raises it again:
#[test]
fn an_error_says_what_it_is() {
    let mut asked = there(&[
        "DECLARE m TEXT; d TEXT; h TEXT; s TEXT; BEGIN RETURN below(a); EXCEPTION WHEN others THEN \
         GET STACKED DIAGNOSTICS m = MESSAGE_TEXT, d = PG_EXCEPTION_DETAIL, \
         h = PG_EXCEPTION_HINT, s = RETURNED_SQLSTATE; RETURN concat_ws(',', s, m, d, h); END",
        "DECLARE d TEXT; BEGIN RETURN 1 / a; EXCEPTION WHEN others THEN \
         GET STACKED DIAGNOSTICS d = PG_EXCEPTION_DETAIL; RETURN '<' || d || '>'; END",
        "BEGIN BEGIN RETURN below(a); EXCEPTION WHEN others THEN RAISE; END; \
         EXCEPTION WHEN SQLSTATE 'AB123' THEN RETURN 'again: ' || SQLERRM; END",
        "BEGIN RETURN below(a); EXCEPTION WHEN others THEN RAISE; END",
        "BEGIN RETURN 1 / a; EXCEPTION WHEN others THEN RETURN below(21); END",
        // One that nobody names goes on by itself.
        "BEGIN RETURN 1 / a; EXCEPTION WHEN unique_violation THEN RETURN 'never'; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(21), f0(1)", "AB123,too large: 21,more,less | 1"),
        ("SELECT f1(0)", "<>"),
        ("SELECT f2(30)", "again: too large: 30"),
        ("SELECT f3(3)", "3"),
    ]);
    asked.query_fails("SELECT f3(21)", "too large: 21");
    asked.query_fails("SELECT f4(0)", "too large: 21");
    asked.query_fails("SELECT f5(0)", "division by zero");
}

#[test]
fn a_query_of_one_row_may_have_others() {
    let asked = there(&[
        "DECLARE n TEXT; BEGIN SELECT name INTO STRICT n FROM item WHERE no = a; RETURN n; \
         EXCEPTION WHEN no_data_found THEN RETURN 'none'; END",
        "DECLARE n TEXT; BEGIN SELECT name INTO STRICT n FROM item WHERE no > a; RETURN n; \
         EXCEPTION WHEN no_data_found OR too_many_rows THEN RETURN SQLERRM; END",
        "DECLARE n INT; BEGIN SELECT size INTO n FROM item WHERE no = a; RETURN 60 / n; \
         EXCEPTION WHEN others THEN RETURN 'none'; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(no) FROM item ORDER BY no", "a ; b ; c"),
        ("SELECT f0(9)", "none"),
        (
            "SELECT f1(0), f1(2), f1(3)",
            "query returned more than one row | c | query returned no rows",
        ),
        (
            "SELECT coalesce(f2(no), '-') FROM item ORDER BY no",
            "6 ; - ; 2",
        ),
    ]);
}

//= docs/tables.md#functions
//# `GET DIAGNOSTICS n = ROW_COUNT`
//# gives the number of rows of the last query.
#[test]
fn a_function_is_told_how_many_rows_there_were() {
    let asked = there(&[
        "DECLARE n INT; BEGIN PERFORM no FROM item WHERE no > a; GET DIAGNOSTICS n = ROW_COUNT; \
         RETURN n; END",
        "DECLARE n INT; m INT; BEGIN SELECT no INTO m FROM item WHERE no > a; \
         GET DIAGNOSTICS n = ROW_COUNT; RETURN n; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(0), f0(2), f0(9)", "3 | 1 | 0"),
        ("SELECT f1(0), f1(9)", "1 | 0"),
    ]);
}
