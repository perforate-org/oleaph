//! What `PostgreSQL` answers about values that nobody can tell before: how many of them there are,
//! and where the same one is read again.

use oleaph_gql::Broken;

use super::people;
use crate::graph::Failed;
use crate::graph::asked::listed;

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT count(*), count(DISTINCT r) FROM (SELECT gen_random_uuid() AS r FROM person) x",
        "4 | 4",
    ),
    ("SELECT count(*) FROM person WHERE random() < 1", "4"),
    ("SELECT count(*) FROM person WHERE random() >= 1", "0"),
    ("SELECT count(*) FROM person WHERE random() = random()", "0"),
    ("SELECT count(DISTINCT random()) FROM person", "4"),
    (
        "SELECT min(random(3, 4)) >= 3, max(random(-9, 4)) <= 4, count(DISTINCT random(7, 7)) FROM person",
        "t | t | 1",
    ),
    (
        "SELECT pg_typeof(random(1, 6)), pg_typeof(random(1, 6000000000))",
        "integer | bigint",
    ),
    (
        "SELECT city, random() < 1 FROM person GROUP BY city ORDER BY city",
        "oslo | t ; pisa | t ; rome | t ; NULL | t",
    ),
    (
        "SELECT count(*) FROM (SELECT city FROM person GROUP BY city HAVING random() < 1) x",
        "4",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT generate_series(1, 3), random() AS r) x",
        "3",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT id, random() AS r FROM person UNION ALL SELECT id, random() FROM person) x",
        "8",
    ),
    (
        "SELECT count(*) FROM (SELECT id FROM person ORDER BY random() LIMIT 2) x",
        "2",
    ),
    (
        "SELECT max(n) FROM (SELECT row_number() OVER (ORDER BY random()) AS n FROM person) x",
        "4",
    ),
    ("SELECT sum(random()) OVER () < 4 FROM person LIMIT 1", "t"),
    (
        "SELECT count(DISTINCT column1) FROM (VALUES (gen_random_uuid()), (gen_random_uuid())) v",
        "2",
    ),
    (
        "SELECT column1, column2 < 1 FROM (VALUES (1, random()), (2, 0.5)) v ORDER BY 1",
        "1 | t ; 2 | t",
    ),
    (
        "SELECT substr(gen_random_uuid()::text, 15, 1), length(gen_random_uuid()::text)",
        "4 | 36",
    ),
    ("SELECT floor(random() * 10)::int BETWEEN 0 AND 9", "t"),
    ("SELECT CASE WHEN random() < 2 THEN 'a' ELSE 'b' END", "a"),
    (
        "SELECT count(*), count(DISTINCT r) FROM (SELECT DISTINCT age > 0, random() AS r FROM person) x",
        "4 | 4",
    ),
    (
        "SELECT name, random() < 1 AS low FROM person ORDER BY id LIMIT 2",
        "ann | t ; bob | t",
    ),
    (
        "WITH RECURSIVE r(n, u) AS (SELECT 1, random() UNION ALL SELECT n + 1, random() FROM r WHERE n < 3) SELECT count(DISTINCT u) FROM r",
        "3",
    ),
    (
        "WITH s AS (SELECT id, random() AS r FROM person) SELECT count(*) FROM s a JOIN s b ON a.id = b.id WHERE a.r = b.r",
        "4",
    ),
    (
        "WITH s AS (SELECT id, random() AS r FROM person), t AS (SELECT * FROM s WHERE id > 1) SELECT count(*) FROM s JOIN t ON s.r = t.r",
        "3",
    ),
    (
        "WITH v AS (SELECT random() AS r), w AS (SELECT r FROM v) SELECT a.r = b.r FROM w a, w b",
        "t",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT (SELECT random()) AS r FROM person) x",
        "1",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT (SELECT random() WHERE p.id > 0) AS r FROM person p) x",
        "4",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT (SELECT random() FROM lives l WHERE l.src = p.id LIMIT 1) AS r FROM person p) x",
        "3",
    ),
    (
        "SELECT count(DISTINCT r) FROM (SELECT (SELECT max(t.r) FROM lives l, LATERAL (SELECT random() AS r WHERE l.src > 0) t WHERE l.dst = c.id) AS r FROM city c) x",
        "3",
    ),
    (
        "SELECT count(DISTINCT t.r) FROM person CROSS JOIN (SELECT random() AS r) t",
        "1",
    ),
    (
        "SELECT count(DISTINCT t.r) FROM person p LEFT JOIN LATERAL (SELECT random() AS r WHERE p.id > 0) t ON true",
        "4",
    ),
    (
        "SELECT p.id, count(DISTINCT r) FROM person p, LATERAL (SELECT random() AS r FROM lives l WHERE l.src = p.id) t GROUP BY p.id ORDER BY p.id",
        "1 | 2 ; 2 | 1 ; 4 | 1",
    ),
    (
        "SELECT count(*) FROM person WHERE EXISTS (SELECT 1 WHERE random() < 1)",
        "4",
    ),
    (
        "SELECT count(*) FROM person p JOIN person q ON p.id = q.id AND random() < 1",
        "4",
    ),
    (
        "SELECT count(*) FROM person p LEFT JOIN person q ON p.id = q.id AND random() > 2 WHERE q.id IS NULL",
        "4",
    ),
    (
        "SELECT count(*) FROM person WHERE id = floor(random() * 0) + 1",
        "1",
    ),
    (
        "SELECT count(*) FROM person WHERE id IN (SELECT id FROM person ORDER BY random() LIMIT 3)",
        "3",
    ),
    (
        "SELECT count(*) FROM person WHERE id NOT IN (SELECT id FROM person ORDER BY random() LIMIT 3)",
        "1",
    ),
    (
        "SELECT count(*) FROM person WHERE id <> ALL (SELECT id FROM person ORDER BY random() LIMIT 3)",
        "1",
    ),
    (
        "SELECT count(*) FROM person p WHERE EXISTS (SELECT 1 FROM (SELECT id FROM person ORDER BY random() LIMIT 3) q WHERE q.id = p.id)",
        "3",
    ),
    (
        "SELECT count(*) FROM person WHERE (id, name) IN (SELECT id, name FROM person WHERE random() < 2)",
        "4",
    ),
    (
        "SELECT count(*) FROM person p WHERE id IN (SELECT src FROM lives l WHERE l.src = p.id AND random() < 1)",
        "3",
    ),
];

/// Changes, a query after each, and what `PostgreSQL` 16 returns and answers.
const CHANGES: &[(&str, &str, &str, &str)] = &[
    (
        "INSERT INTO person (id, name) VALUES (5, gen_random_uuid()::text), (6, gen_random_uuid()::text)",
        "",
        "SELECT count(DISTINCT name) FROM person WHERE id > 4",
        "2",
    ),
    (
        "INSERT INTO person (id, name) SELECT n, gen_random_uuid()::text FROM generate_series(5, 9) AS g(n)",
        "",
        "SELECT count(DISTINCT name) FROM person WHERE id > 4",
        "5",
    ),
    (
        "UPDATE person SET name = random()::text, age = floor(random())",
        "",
        "SELECT count(DISTINCT name), max(age) FROM person",
        "4 | 0",
    ),
    (
        "UPDATE person SET (name, age) = (random()::text, 1) WHERE id < 3",
        "",
        "SELECT count(DISTINCT name) FROM person WHERE age = 1",
        "2",
    ),
    (
        "UPDATE person SET age = 0 WHERE random() > 2",
        "",
        "SELECT count(*) FROM person WHERE age = 0",
        "0",
    ),
    (
        "DELETE FROM lives WHERE random() < 1",
        "",
        "SELECT count(*) FROM lives",
        "0",
    ),
    (
        "DELETE FROM lives WHERE since IN (SELECT since FROM lives ORDER BY random() LIMIT 3)",
        "",
        "SELECT count(*) FROM lives",
        "1",
    ),
    (
        "INSERT INTO person (id, name) VALUES (1, 'x'), (5, 'y') ON CONFLICT (id) DO UPDATE SET age = floor(random())",
        "",
        "SELECT id, age FROM person WHERE id IN (1, 5) ORDER BY id",
        "1 | 0 ; 5 | NULL",
    ),
    (
        "WITH r AS (SELECT gen_random_uuid()::text AS u), a AS (INSERT INTO person (id, name) SELECT 5, u FROM r RETURNING name), b AS (INSERT INTO person (id, name) SELECT 6, u FROM r RETURNING name) SELECT a.name = b.name FROM a, b",
        "t",
        "SELECT count(DISTINCT name) FROM person WHERE id > 4",
        "1",
    ),
    (
        "WITH r AS (SELECT id, random()::text AS u FROM person) UPDATE person SET name = r.u FROM r WHERE r.id = person.id RETURNING person.name = r.u",
        "t ; t ; t ; t",
        "SELECT count(DISTINCT name) FROM person",
        "4",
    ),
];

#[test]
fn a_value_is_drawn_as_often_as_in_postgresql() {
    people().agrees(ANSWERS);
}

#[test]
fn what_is_drawn_is_written_as_in_postgresql() {
    for (change, returned, after, answer) in CHANGES {
        let mut asked = people();
        let rows = listed(&asked.returned(change));
        assert_eq!(rows.join(" ; "), *returned, "{change}");
        asked.agrees(&[(after, answer)]);
    }
}

#[test]
fn a_procedure_is_known_by_its_name_and_what_it_yields() {
    let mut asked = people();
    let drawn = "CALL random() YIELD value AS a CALL gen_random_uuid() YIELD value \
                 RETURN a < 1, value IS NULL";
    assert_eq!(listed(&asked.gql(drawn)), ["t | f"]);
    asked.gql_fails("CALL random() YIELD other RETURN other", "other");
    let unknown = "CALL anything() YIELD value RETURN value";
    asked.gql_fails(unknown, "a call of a procedure");
    let unasked = "CALL random(1) YIELD value RETURN value";
    asked.gql_fails(unasked, "a call with these arguments");
}

#[test]
fn a_column_is_set_to_what_it_is_without_a_word() {
    let mut asked = people();
    asked.does("CREATE TABLE t (id SERIAL, name TEXT DEFAULT 'none', a INTEGER PRIMARY KEY)");
    asked.changes("INSERT INTO t (id, name, a) VALUES (41, 'x', 1)");
    let back = "UPDATE t SET id = DEFAULT, name = DEFAULT RETURNING id, name";
    assert_eq!(listed(&asked.returned(back)), ["1 | none"]);
    let met = "INSERT INTO t (a) VALUES (1) ON CONFLICT (a) \
               DO UPDATE SET name = excluded.name || '!' RETURNING id, name";
    assert_eq!(listed(&asked.returned(met)), ["1 | none!"]);
}

#[test]
fn a_sequence_is_named_the_same_for_all_rows_and_by_whoever_may_write() {
    let mut asked = people();
    asked.does("CREATE SEQUENCE s MAXVALUE 3");
    asked.does("CREATE TABLE t (id SERIAL, name TEXT)");
    asked.changes("INSERT INTO t (id) VALUES (41), (42)");
    let set = "SELECT setval(pg_get_serial_sequence('t', 'id'), max(id), true) FROM t";
    assert_eq!(listed(&asked.returned(set)), ["42"]);
    let next = "SELECT id, nextval('S'::regclass) FROM t ORDER BY id";
    assert_eq!(listed(&asked.returned(next)), ["41 | 1", "42 | 2"]);
    let none = "SELECT nextval(NULL), nextval(pg_get_serial_sequence('t'::text, NULL::text)), \
                nextval(pg_get_serial_sequence('t', 'name'))";
    assert_eq!(listed(&asked.returned(none)), ["NULL | NULL | NULL"]);
    let named = "SELECT nextval(pg_get_serial_sequence('t'::text, 'id'::text))";
    assert_eq!(listed(&asked.returned(named)), ["1"]);
    let numbered =
        "SELECT setval(pg_get_serial_sequence('t', 'id'), 5, false), setval('t_id_seq', 6)";
    assert_eq!(listed(&asked.returned(numbered)), ["5 | 6"]);
    for (text, why) in [
        ("SELECT nextval('x')", "the sequence x does not exist"),
        (
            "SELECT nextval('other.s')",
            "the sequence other.s does not exist",
        ),
        (
            "SELECT nextval(pg_get_serial_sequence('t', 'x'))",
            "the sequence t.x does not exist",
        ),
        (
            "SELECT nextval(name) FROM t",
            "a sequence that each row names",
        ),
        (
            "SELECT setval('s', 4)",
            "out of bounds for the sequence (1..3)",
        ),
        (
            "SELECT nextval('s') FROM (VALUES (1), (2), (3), (4)) AS v (a)",
            "reached the last number of the sequence, 3",
        ),
    ] {
        asked.change_fails(text, why);
    }
}

#[test]
fn only_a_graph_that_somebody_hears_takes_notices() {
    let mut asked = people();
    for (text, why) in [
        ("SELECT pg_notify('a', name) FROM person", "nobody"),
        ("SELECT pg_notify(city, 'x') FROM person", "cannot be empty"),
        ("SELECT pg_notify('a', repeat('x', 8000))", "too long"),
    ] {
        asked.change_fails(text, why);
    }
}

#[test]
fn a_query_may_make_ids_of_either_kind() {
    let mut asked = people();
    let made = asked.returned("SELECT uuidv4() = uuidv7(), pg_typeof(uuidv7())");
    assert_eq!(listed(&made), ["f | uuid"]);
}

#[test]
fn a_graph_that_gives_too_few_numbers_is_found_out() {
    let mut asked = people();
    asked.does("CREATE SEQUENCE s");
    let mut idle = asked.held().clone().idle();
    let error = idle.sql_edit("SELECT nextval('s')").err();
    let lost = matches!(error, Some(Failed::Broken(Broken::Lost)));
    assert!(lost, "{error:?}");
}

#[test]
fn a_row_that_is_there_is_given_what_the_new_one_would_have_drawn() {
    let mut asked = people();
    asked.does(
        "CREATE TABLE t (id SERIAL, key UUID DEFAULT gen_random_uuid(), a INTEGER PRIMARY KEY)",
    );
    asked.changes("INSERT INTO t (id, a) VALUES (41, 1), (42, 2)");
    let met = "INSERT INTO t (a) VALUES (1), (2), (3) ON CONFLICT (a) \
               DO UPDATE SET id = excluded.id, key = excluded.key RETURNING a, id";
    let met = listed(&asked.returned(met));
    assert_eq!(met, ["1 | 1", "2 | 2", "3 | 3"]);
    let keys = "SELECT count(DISTINCT key), count(key) FROM t";
    asked.agrees(&[(keys, "3 | 3")]);
    // Those that may not be given are the sequence's all the same.
    asked.does("CREATE TABLE u (id INTEGER GENERATED ALWAYS AS IDENTITY, a INTEGER UNIQUE)");
    asked.changes("INSERT INTO u (a) VALUES (1)");
    let filtered = "INSERT INTO u (a) VALUES (1), (2) ON CONFLICT (a) \
                    DO UPDATE SET a = 9 WHERE excluded.id = u.id RETURNING a, id";
    assert_eq!(listed(&asked.returned(filtered)), ["9 | 1", "2 | 2"]);
}
