//! Functions in PL/pgSQL that do something again and again.

use crate::graph::asked::Asked;

/// A table whose rows lie below one another, one that says what happened, and these functions.
fn there(functions: &[&str]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INT PRIMARY KEY, size INT, name TEXT, up INT)");
    asked.does("CREATE TABLE log (no BIGINT PRIMARY KEY, said TEXT)");
    asked.changes(
        "INSERT INTO item VALUES (1, 10, 'a', NULL), (2, NULL, 'b', 1), (3, 30, 'c', 2), (4, 5, 'd', 3)",
    );
    for text in functions {
        asked.does(text);
    }
    asked
}

/// The function called `head`, such as `f(a INT) RETURNS INT`, that does what `body` says.
fn function(head: &str, body: &str) -> String {
    format!("CREATE FUNCTION {head} LANGUAGE plpgsql AS $$ {body} $$")
}

//= docs/tables.md#functions
//# The steps of a loop are taken again and again: those of `LOOP` until one of them says `EXIT`, those
//# of `WHILE` as long as its condition is true, and those of `FOR` and `FOREACH` for each number, row or
//# entry of an array.
#[test]
fn loops_go_on_until_they_are_told_to_end() {
    let mut asked = there(&[]);
    for (head, body) in [
        (
            "collatz(a INT) RETURNS INT",
            "DECLARE n INT := 0; BEGIN WHILE a <> 1 LOOP \
               IF a % 2 = 0 THEN a := a / 2; ELSE a := 3 * a + 1; END IF; n := n + 1; \
             END LOOP; RETURN n; END",
        ),
        (
            "fib(a INT) RETURNS INT",
            "DECLARE x INT := 0; y INT := 1; t INT; BEGIN LOOP \
               EXIT WHEN a <= 0; t := x + y; x := y; y := t; a := a - 1; \
             END LOOP; RETURN x; END",
        ),
        (
            "pairs(a INT) RETURNS TEXT",
            "DECLARE s TEXT := ''; BEGIN <<outer>> FOR i IN 1..a LOOP FOR j IN 1..a LOOP \
               CONTINUE outer WHEN j > i; EXIT outer WHEN i * j > 6; s := s || i || j || ' '; \
             END LOOP; END LOOP outer; RETURN s; END",
        ),
        (
            "early(a INT) RETURNS INT",
            "BEGIN FOR i IN 1..100 LOOP IF i * i > a THEN RETURN i; END IF; END LOOP; \
             RETURN -1; END",
        ),
        (
            "swap(a TEXT, b TEXT, n INT) RETURNS TEXT",
            "DECLARE t TEXT; BEGIN WHILE n > 0 LOOP \
               t := a; a := b; b := t; n := n - 1; END LOOP; RETURN a || '/' || b; END",
        ),
    ] {
        asked.does(&function(head, body));
    }
    asked.agrees(&[
        ("SELECT collatz(1), collatz(6), collatz(27)", "0 | 8 | 111"),
        (
            "SELECT fib(0), fib(1), fib(10), fib(40)",
            "0 | 1 | 55 | 102334155",
        ),
        ("SELECT pairs(2), pairs(4)", "11 21 22  | 11 21 22 31 32 "),
        ("SELECT early(0), early(50), early(10000)", "1 | 8 | -1"),
        ("SELECT swap('a', 'b', 3)", "b/a"),
        (
            "SELECT no FROM item WHERE collatz(no) > 1 ORDER BY collatz(no)",
            "4 ; 3",
        ),
    ]);
}

#[test]
fn a_loop_counts_up_or_down() {
    let mut asked = there(&[]);
    for (head, body) in [
        (
            "fac(a INT) RETURNS BIGINT",
            "DECLARE r BIGINT := 1; BEGIN FOR i IN 1..a LOOP r := r * i; END LOOP; RETURN r; END",
        ),
        (
            "down(a INT) RETURNS TEXT",
            "DECLARE s TEXT := ''; BEGIN FOR i IN REVERSE a..1 BY 3 LOOP s := s || i || ' '; \
             END LOOP; RETURN s; END",
        ),
        (
            "many(a INT, b INT) RETURNS INT",
            "DECLARE i INT := 0; BEGIN FOR n IN a..b LOOP i := i + 1; END LOOP; RETURN i; END",
        ),
        (
            "by(a INT, b INT) RETURNS INT",
            "DECLARE n INT := 0; BEGIN FOR i IN 1..a BY b LOOP n := n + 1; END LOOP; RETURN n; END",
        ),
        (
            "seen(a INT) RETURNS TEXT",
            "BEGIN FOR i IN 1..a LOOP NULL; END LOOP; IF FOUND THEN RETURN 'yes'; END IF; \
             RETURN 'no'; END",
        ),
    ] {
        asked.does(&function(head, body));
    }
    asked.agrees(&[
        (
            "SELECT fac(0), fac(5), fac(20)",
            "1 | 120 | 2432902008176640000",
        ),
        ("SELECT sum(fac(no)) FROM item", "33"),
        ("SELECT down(10), down(0)", "10 7 4 1  | "),
        ("SELECT many(1, 5), many(5, 1), many(-2, 2)", "5 | 0 | 5"),
        ("SELECT many(2147483646, 2147483647)", "2"),
        ("SELECT by(10, 3), by(10, 100)", "4 | 1"),
        ("SELECT seen(0), seen(2)", "no | yes"),
    ]);
    for (text, why) in [
        ("SELECT fac(21)", "bigint out of range"),
        ("SELECT fac(NULL)", "upper bound of FOR loop cannot be null"),
        (
            "SELECT many(NULL, 1)",
            "lower bound of FOR loop cannot be null",
        ),
        (
            "SELECT by(10, 0)",
            "BY value of FOR loop must be greater than zero",
        ),
    ] {
        asked.query_fails(text, why);
    }
}

#[test]
fn a_loop_goes_through_an_array() {
    let mut asked = there(&[]);
    for (head, body) in [
        (
            "total(v INT[]) RETURNS INT",
            "DECLARE x INT; t INT := 0; BEGIN FOREACH x IN ARRAY v LOOP \
               t := t + coalesce(x, 100); END LOOP; RETURN t; END",
        ),
        (
            "doubled(v INT[]) RETURNS INT[]",
            "DECLARE r INT[] := '{}'; BEGIN FOR i IN 1..coalesce(array_length(v, 1), 0) LOOP \
               r := r || v[i] * 2; END LOOP; RETURN r; END",
        ),
        (
            "past(v INT[]) RETURNS BOOLEAN",
            "BEGIN FOR i IN 0..0 LOOP RETURN v[i] IS NULL AND v[4] IS NULL; END LOOP; \
             RETURN false; END",
        ),
    ] {
        asked.does(&function(head, body));
    }
    asked.agrees(&[
        (
            "SELECT total('{1,2,3}'), total('{}'), total('{1,NULL}')",
            "6 | 0 | 101",
        ),
        (
            "SELECT doubled('{1,2,3}')::text, doubled('{}')::text",
            "{2,4,6} | {}",
        ),
        ("SELECT past('{1,2,3}')", "t"),
    ]);
    asked.query_fails("SELECT total(NULL)", "FOREACH expression must not be null");
}

//= docs/tables.md#functions
//# A loop may go through the rows of a query, and ask others in each of its turns.
#[test]
fn a_loop_goes_through_rows_and_asks_for_others() {
    let mut asked = there(&[]);
    for (head, body) in [
        (
            "names(lo INT) RETURNS TEXT",
            "DECLARE r RECORD; s TEXT := ''; BEGIN \
             FOR r IN SELECT * FROM item WHERE no >= lo ORDER BY no LOOP \
               s := s || r.name || coalesce(r.size, 0); END LOOP; \
             IF NOT FOUND THEN RETURN 'none'; END IF; RETURN s; END",
        ),
        (
            "two(lo INT) RETURNS TEXT",
            "DECLARE n INT; t TEXT; s TEXT := ''; BEGIN \
             FOR n, t IN SELECT no, name FROM item ORDER BY no DESC LOOP \
               EXIT WHEN n < lo; s := s || t || n; END LOOP; RETURN s || t; END",
        ),
        (
            "way(a INT) RETURNS TEXT",
            "DECLARE p INT; s TEXT := ''; c TEXT; BEGIN LOOP \
               SELECT up, name INTO p, c FROM item WHERE no = a; \
               EXIT WHEN NOT FOUND; s := s || c; EXIT WHEN p IS NULL; a := p; \
             END LOOP; RETURN s; END",
        ),
        (
            "below(a INT) RETURNS INT",
            "DECLARE c INT; t INT := 0; BEGIN FOR i IN 1..a LOOP \
               SELECT count(*) INTO c FROM item WHERE no <= i; t := t + c; \
             END LOOP; RETURN t; END",
        ),
        (
            "within(a INT) RETURNS TEXT",
            "DECLARE r RECORD; q RECORD; s TEXT := ''; BEGIN \
             FOR r IN SELECT no FROM item WHERE no <= a ORDER BY no LOOP \
               FOR q IN SELECT name FROM item WHERE no > r.no ORDER BY no LOOP \
                 s := s || r.no || q.name || ' '; END LOOP; \
             END LOOP; RETURN s; END",
        ),
    ] {
        asked.does(&function(head, body));
    }
    asked.agrees(&[
        (
            "SELECT names(0), names(3), names(9)",
            "a10b0c30d5 | c30d5 | none",
        ),
        (
            "SELECT names(no) FROM item ORDER BY no",
            "a10b0c30d5 ; b0c30d5 ; c30d5 ; d5",
        ),
        ("SELECT two(0), two(3), two(9)", "d4c3b2a1a | d4c3b | d"),
        (
            "SELECT no, way(no) FROM item ORDER BY no",
            "1 | a ; 2 | ba ; 3 | cba ; 4 | dcba",
        ),
        ("SELECT way(4), way(9)", "dcba | "),
        (
            "SELECT no, below(no) FROM item ORDER BY no",
            "1 | 1 ; 2 | 3 ; 3 | 6 ; 4 | 10",
        ),
        ("SELECT below(3)", "6"),
        ("SELECT within(2)", "1b 1c 1d 2c 2d "),
        (
            "SELECT no, within(no) FROM item WHERE no < 3 ORDER BY no",
            "1 | 1b 1c 1d  ; 2 | 1b 1c 1d 2c 2d ",
        ),
    ]);
}

#[test]
fn what_fails_in_a_turn_fails_the_statement() {
    let mut asked = there(&[]);
    asked.does(&function(
        "ever() RETURNS INT",
        "DECLARE a INT := 0; BEGIN WHILE a > -1 LOOP SELECT no INTO a FROM item WHERE no = 1; \
         a := 10 / (a - 1); END LOOP; RETURN a; END",
    ));
    asked.query_fails("SELECT ever()", "division by zero");
}

//= docs/tables.md#triggers
//# What a trigger does in a loop is done for one row after another, if it
//# writes anything.
#[test]
fn a_trigger_does_something_again_and_again() {
    let mut asked = there(&[
        "CREATE FUNCTION apart() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           FOR i IN 1..NEW.size LOOP \
             INSERT INTO log SELECT count(*), NEW.name || i FROM log; EXIT WHEN i = 3; \
           END LOOP; RETURN NULL; END $$",
        "CREATE FUNCTION raised() RETURNS trigger LANGUAGE plpgsql AS $$ \
         DECLARE p INT := NEW.up; BEGIN WHILE p IS NOT NULL LOOP \
           UPDATE item SET size = coalesce(size, 0) + 1 WHERE no = p; \
           SELECT up INTO p FROM item WHERE no = p; END LOOP; RETURN NULL; END $$",
        "CREATE FUNCTION padded() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           WHILE length(NEW.name) < 3 LOOP NEW.name := NEW.name || '_'; END LOOP; \
           RETURN NEW; END $$",
        "CREATE FUNCTION told() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE r RECORD; BEGIN \
           FOR r IN SELECT no, name FROM added ORDER BY no LOOP FOR i IN 1..r.no - 20 LOOP \
             INSERT INTO log SELECT count(*), r.name || i FROM log; END LOOP; \
           END LOOP; RETURN NULL; END $$",
        "CREATE TRIGGER one AFTER INSERT ON item FOR EACH ROW EXECUTE FUNCTION apart()",
    ]);
    let log = "SELECT said FROM log ORDER BY no";
    asked.changes("INSERT INTO item VALUES (5, 2, 'e', 4), (6, 0, 'f', NULL), (7, 7, 'g', 1)");
    asked.agrees(&[(log, "e1 ; e2 ; g1 ; g2 ; g3")]);
    asked.changes("DELETE FROM log");
    asked.does("DROP TRIGGER one ON item");
    asked.does("CREATE TRIGGER two AFTER INSERT ON item FOR EACH ROW EXECUTE FUNCTION raised()");
    asked.changes("INSERT INTO item VALUES (8, 1, 'h', 5), (9, 1, 'i', 8)");
    let sizes = "SELECT no, size FROM item WHERE no <> 7 ORDER BY no";
    let raised = "1 | 12 ; 2 | 2 ; 3 | 32 ; 4 | 7 ; 5 | 4 ; 6 | 0 ; 8 | 2 ; 9 | 1";
    asked.agrees(&[(sizes, raised)]);
    asked.does("DROP TRIGGER two ON item");
    asked.does(
        "CREATE TRIGGER three AFTER INSERT ON item REFERENCING NEW TABLE AS added \
         EXECUTE FUNCTION told()",
    );
    asked.does("CREATE TRIGGER four BEFORE INSERT ON item FOR EACH ROW EXECUTE FUNCTION padded()");
    asked.changes("INSERT INTO item SELECT n, n, 'x' FROM generate_series(20, 22) n");
    asked.agrees(&[(log, "x__1 ; x__1 ; x__2")]);
}
