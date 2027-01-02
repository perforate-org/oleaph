//! Variables of functions in PL/pgSQL that are rows, and what has to be true.

use crate::graph::asked::Asked;

/// A table, and the function `f(a INT) RETURNS TEXT` that does what each of these says, called `f0`
/// and so on.
fn there(bodies: &[&str]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT)");
    asked.changes("INSERT INTO item VALUES (1, 10, 'a'), (2, NULL, 'b'), (3, 30, 'c')");
    asked.does(
        "CREATE FUNCTION check_size(s INT) RETURNS INT LANGUAGE plpgsql AS $$ BEGIN \
           IF s > 20 THEN RAISE EXCEPTION 'too large: %', s; END IF; RETURN s; END $$",
    );
    for (nth, body) in bodies.iter().enumerate() {
        asked.does(&format!(
            "CREATE FUNCTION f{nth}(a INT) RETURNS TEXT LANGUAGE plpgsql AS $$ {body} $$"
        ));
    }
    asked
}

//= docs/tables.md#functions
//# A variable may be a whole row: a `RECORD` has the columns of whatever row it is given last, and one
//# of the type `person` or `person%ROWTYPE` those of the table `person`.
#[test]
fn a_variable_may_be_a_whole_row() {
    let mut asked = there(&[
        "DECLARE r RECORD; BEGIN SELECT * INTO r FROM item WHERE no = a; RETURN r.no || r.name; END",
        "DECLARE r item; BEGIN SELECT * INTO r FROM item WHERE no = a; r.name := upper(r.name); \
         r.size := coalesce(r.size, 0) + 1; RETURN r.name || r.size; END",
        "DECLARE r item%ROWTYPE; BEGIN r.size := a; RETURN r.size + coalesce(r.no, 1); END",
        "DECLARE r RECORD; BEGIN SELECT 1 AS x INTO r; SELECT name AS y INTO r FROM item WHERE no = a; \
         RETURN coalesce(r.y, 'none'); END",
        "DECLARE n item.size%TYPE := a; m n%TYPE; BEGIN m := n + 1; RETURN m; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(no) FROM item ORDER BY no", "1a ; 2b ; 3c"),
        ("SELECT f1(no) FROM item ORDER BY no", "A11 ; B1 ; C31"),
        ("SELECT f2(5)", "6"),
        ("SELECT f3(1), f3(9)", "a | none"),
        ("SELECT f4(1)", "2"),
    ]);
}

#[test]
fn a_row_is_what_the_turn_before_left_it() {
    let mut asked = there(&[
        "DECLARE r RECORD; s TEXT := ''; BEGIN SELECT 'z' AS name, 0 AS no INTO r; \
         FOR i IN 1..a LOOP s := s || r.name; SELECT no, name INTO r FROM item WHERE no = i; \
         END LOOP; RETURN s || coalesce(r.name, '-'); END",
        "DECLARE r item; s TEXT := ''; BEGIN FOR i IN 1..a LOOP s := s || coalesce(r.size, 7); \
         r.size := i; END LOOP; RETURN s || r.size; END",
        "DECLARE r RECORD; i INT := a; BEGIN WHILE i > 0 LOOP \
           SELECT name INTO r FROM item WHERE no = i; EXIT WHEN FOUND; i := i - 1; END LOOP; \
         RETURN r.name; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(1), f0(3), f0(4)", "za | zabc | zabc-"),
        ("SELECT f1(3)", "7123"),
        ("SELECT f2(3), f2(9), f2(1)", "c | c | a"),
    ]);
}

//= docs/tables.md#functions
//# With `INTO STRICT` the query has to give one row, and `ASSERT` fails where its condition is not true.
#[test]
fn what_has_to_be_true_is() {
    let mut asked = there(&[
        "DECLARE n INT; BEGIN SELECT no INTO STRICT n FROM item WHERE no >= a; RETURN n; END",
        "DECLARE r item; BEGIN SELECT * INTO STRICT r FROM item WHERE no = a; RETURN r.name; END",
        "BEGIN ASSERT a < 3; RETURN 'ok'; END",
        "BEGIN ASSERT a < 3, 'not ' || a; RETURN 'ok'; END",
        "BEGIN ASSERT NULL; RETURN 'ok'; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(3), f1(2)", "3 | b"),
        ("SELECT f2(2), f3(1)", "ok | ok"),
    ]);
    for (text, why) in [
        ("SELECT f0(4)", "query returned no rows"),
        ("SELECT f0(2)", "query returned more than one row"),
        ("SELECT f1(7)", "query returned no rows"),
        ("SELECT f2(3)", "assertion failed"),
        ("SELECT f3(4)", "not 4"),
        ("SELECT f4(4)", "assertion failed"),
    ] {
        asked.query_fails(text, why);
    }
}

//= docs/tables.md#functions
//# `PERFORM` computes what a query gives for all of its rows, and keeps none of it.
#[test]
fn what_is_performed_is_done_for_every_row() {
    let mut asked = there(&[
        "BEGIN PERFORM check_size(size) FROM item WHERE no <= a; RETURN FOUND; END",
        "BEGIN PERFORM check_size(a); RETURN 'ok'; END",
        "BEGIN PERFORM * FROM item WHERE no = a; RETURN FOUND; END",
        "BEGIN FOR i IN 1..a LOOP PERFORM check_size(i * 10); END LOOP; RETURN 'ok'; END",
    ]);
    asked.agrees(&[
        ("SELECT f0(0), f0(2)", "false | true"),
        ("SELECT f1(20)", "ok"),
        ("SELECT f2(2), f2(4)", "true | false"),
        ("SELECT f3(2)", "ok"),
    ]);
    for (text, why) in [
        ("SELECT f0(3)", "too large: 30"),
        ("SELECT f1(21)", "too large: 21"),
        ("SELECT f3(3)", "too large: 30"),
    ] {
        asked.query_fails(text, why);
    }
}

#[test]
fn a_trigger_may_have_rows_and_assertions() {
    let mut asked = there(&[]);
    asked.does("CREATE TABLE log (no INT PRIMARY KEY, name TEXT)");
    asked.does(
        "CREATE FUNCTION before() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE r item; BEGIN \
           r.size := NEW.size * 2; PERFORM check_size(NEW.size); \
           ASSERT NEW.no < 90, 'no ' || NEW.no; NEW.size := r.size; RETURN NEW; END $$",
    );
    asked.does(
        "CREATE FUNCTION after() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE r RECORD; BEGIN \
           FOR i IN 1..2 LOOP SELECT no, name INTO STRICT r FROM item WHERE no = i; \
             INSERT INTO log VALUES (NEW.no * 10 + i, r.name); END LOOP; \
           INSERT INTO log VALUES (NEW.no * 10, r.name); RETURN NULL; END $$",
    );
    asked.does("CREATE TRIGGER b BEFORE INSERT ON item FOR EACH ROW EXECUTE FUNCTION before()");
    asked.does("CREATE TRIGGER a AFTER INSERT ON item FOR EACH ROW EXECUTE FUNCTION after()");
    asked.changes("INSERT INTO item VALUES (5, 4, 'e')");
    asked.agrees(&[
        ("SELECT size FROM item WHERE no = 5", "8"),
        (
            "SELECT no, name FROM log ORDER BY no",
            "50 | b ; 51 | a ; 52 | b",
        ),
    ]);
    asked.change_fails("INSERT INTO item VALUES (6, 21, 'f')", "too large: 21");
    asked.change_fails("INSERT INTO item VALUES (91, 1, 'f')", "no 91");
}
