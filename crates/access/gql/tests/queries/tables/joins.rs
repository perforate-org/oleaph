//! What `PostgreSQL` answers to joins that keep the rows of either side.

use crate::graph::asked::Asked;

const TABLES: &[&str] = &[
    "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT, age INTEGER, city TEXT)",
    "CREATE TABLE city (id INTEGER PRIMARY KEY, name TEXT, size INTEGER)",
    "CREATE EDGE TABLE lives (FROM person TO city, since INTEGER)",
];

const ROWS: &[&str] = &[
    "INSERT INTO person VALUES
     (1, 'ann', 30, 'oslo'), (2, 'bob', 41, 'rome'), (3, 'cid', NULL, 'pisa'), (4, 'dan', 25, NULL)",
    "INSERT INTO city VALUES (10, 'oslo', 7), (20, 'rome', NULL), (30, 'bern', 1)",
    "INSERT INTO lives (src, dst, since) VALUES (1, 10, 2001), (1, 20, 2002), (2, 20, 2003), (4, 30, 2004)",
];

/// Queries, and what `PostgreSQL` 16 answers to each, where the edges are a table of `src` and
/// `dst`.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT p.id, c.id FROM person p RIGHT JOIN city c ON p.city = c.name ORDER BY c.id",
        "1 | 10 ; 2 | 20 ; NULL | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p RIGHT JOIN city c ON p.city = c.name AND p.age > 30 ORDER BY c.id",
        "NULL | 10 ; 2 | 20 ; NULL | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p RIGHT JOIN city c ON p.city = c.name WHERE p.id IS NULL",
        "NULL | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p FULL JOIN city c ON p.city = c.name ORDER BY p.id, c.id",
        "1 | 10 ; 2 | 20 ; 3 | NULL ; 4 | NULL ; NULL | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p FULL JOIN city c ON false ORDER BY p.id, c.id",
        "1 | NULL ; 2 | NULL ; 3 | NULL ; 4 | NULL ; NULL | 10 ; NULL | 20 ; NULL | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p FULL JOIN city c ON p.city = c.name WHERE p.id IS NULL OR c.id IS NULL ORDER BY p.id, c.id",
        "3 | NULL ; 4 | NULL ; NULL | 30",
    ),
    (
        "SELECT count(*), count(p.id), count(c.id) FROM person p FULL JOIN city c ON p.city = c.name",
        "5 | 4 | 3",
    ),
    (
        "SELECT p.id, l.src, l.dst, l.since FROM person p LEFT JOIN lives l ON l.src = p.id ORDER BY p.id, l.dst",
        "1 | 1 | 10 | 2001 ; 1 | 1 | 20 | 2002 ; 2 | 2 | 20 | 2003 ; 3 | NULL | NULL | NULL ; 4 | 4 | 30 | 2004",
    ),
    (
        "SELECT p.id FROM person p LEFT JOIN lives l ON l.src = p.id WHERE l.src IS NULL",
        "3",
    ),
    (
        "SELECT p.id, l.src, l.dst FROM lives l RIGHT JOIN person p ON l.src = p.id ORDER BY p.id, l.dst",
        "1 | 1 | 10 ; 1 | 1 | 20 ; 2 | 2 | 20 ; 3 | NULL | NULL ; 4 | 4 | 30",
    ),
    (
        "SELECT p.id, l.src, l.dst, c.name FROM person p LEFT JOIN (lives l JOIN city c ON c.id = l.dst) ON l.src = p.id ORDER BY p.id, l.dst",
        "1 | 1 | 10 | oslo ; 1 | 1 | 20 | rome ; 2 | 2 | 20 | rome ; 3 | NULL | NULL | NULL ; 4 | 4 | 30 | bern",
    ),
    (
        "SELECT p.id, l.dst, c.name FROM person p LEFT JOIN (lives l JOIN city c ON c.id = l.dst AND c.size > 5) ON l.src = p.id ORDER BY p.id, l.dst",
        "1 | 10 | oslo ; 2 | NULL | NULL ; 3 | NULL | NULL ; 4 | NULL | NULL",
    ),
    (
        "SELECT p.id, l.dst, c.name FROM person p LEFT JOIN (lives l LEFT JOIN city c ON c.id = l.dst AND c.size > 5) ON l.src = p.id ORDER BY p.id, l.dst",
        "1 | 10 | oslo ; 1 | 20 | NULL ; 2 | 20 | NULL ; 3 | NULL | NULL ; 4 | 30 | NULL",
    ),
    (
        "SELECT c.id, p.id, l.since FROM person p JOIN lives l ON l.src = p.id RIGHT JOIN city c ON c.id = l.dst AND p.age > 30 ORDER BY c.id, l.since",
        "10 | NULL | NULL ; 20 | 2 | 2003 ; 30 | NULL | NULL",
    ),
    (
        "SELECT c.id, p.id, l.src, l.dst FROM person p JOIN lives l ON l.src = p.id AND l.since > 2002 FULL JOIN city c ON c.id = l.dst ORDER BY c.id, l.src",
        "10 | NULL | NULL | NULL ; 20 | 2 | 2 | 20 ; 30 | 4 | 4 | 30",
    ),
    (
        "SELECT p.id, l.src, l.dst, c.id FROM person p FULL JOIN (lives l JOIN city c ON c.id = l.dst) ON l.src = p.id AND c.size = 7 ORDER BY p.id, l.src, l.dst",
        "1 | 1 | 10 | 10 ; 2 | NULL | NULL | NULL ; 3 | NULL | NULL | NULL ; 4 | NULL | NULL | NULL ; NULL | 1 | 20 | 20 ; NULL | 2 | 20 | 20 ; NULL | 4 | 30 | 30",
    ),
    (
        "SELECT name, p.id, c.id FROM person p RIGHT JOIN city c USING (name) ORDER BY c.id",
        "oslo | NULL | 10 ; rome | NULL | 20 ; bern | NULL | 30",
    ),
    (
        "SELECT city, p.id, k.n FROM person p FULL JOIN (VALUES ('oslo', 1), ('kyiv', 2), (NULL, 3)) k (city, n) USING (city) ORDER BY p.id, k.n",
        "oslo | 1 | 1 ; rome | 2 | NULL ; pisa | 3 | NULL ; NULL | 4 | NULL ; kyiv | NULL | 2 ; NULL | NULL | 3",
    ),
    (
        "SELECT city, count(*) FROM person p FULL JOIN (VALUES ('oslo', 1), ('kyiv', 2)) k (city, n) USING (city) GROUP BY city ORDER BY city NULLS FIRST",
        "NULL | 1 ; kyiv | 1 ; oslo | 1 ; pisa | 1 ; rome | 1",
    ),
    (
        "SELECT * FROM (VALUES (1, 2), (2, 3)) a (x, y) NATURAL FULL JOIN (VALUES (2, 9), (3, 8)) b (x, z) ORDER BY x",
        "1 | 2 | NULL ; 2 | 3 | 9 ; 3 | NULL | 8",
    ),
    (
        "SELECT * FROM (VALUES (1, 2), (2, 3)) a (x, y) NATURAL LEFT JOIN (VALUES (2, 9), (3, 8)) b (x, z) ORDER BY x",
        "1 | 2 | NULL ; 2 | 3 | 9",
    ),
    (
        "SELECT * FROM (VALUES (1, 2), (2, 3)) a (x, y) NATURAL RIGHT JOIN (VALUES (2, 9), (3, 8)) b (x, z) ORDER BY x",
        "2 | 3 | 9 ; 3 | NULL | 8",
    ),
    (
        "SELECT * FROM (VALUES (1)) a (x) NATURAL JOIN (VALUES (2)) b (y)",
        "1 | 2",
    ),
    (
        "SELECT * FROM (VALUES (1), (2)) a (x) FULL JOIN (VALUES (2), (3)) b (x) USING (x) FULL JOIN (VALUES (3), (4)) c (x) USING (x) ORDER BY x",
        "1 ; 2 ; 3 ; 4",
    ),
    (
        "SELECT x AS k, a.x, b.x, c.x FROM (VALUES (1), (2)) a (x) FULL JOIN (VALUES (2), (3)) b (x) USING (x) FULL JOIN (VALUES (3), (4)) c (x) USING (x) ORDER BY k",
        "1 | 1 | NULL | NULL ; 2 | 2 | 2 | NULL ; 3 | NULL | 3 | 3 ; 4 | NULL | NULL | 4",
    ),
    (
        "SELECT * FROM (VALUES (1, 2)) a (x, y) JOIN (VALUES (1, 3)) b (x, z) USING (x) JOIN (VALUES (2, 3, 4)) c (y, z, w) USING (z, y)",
        "3 | 2 | 1 | 4",
    ),
    (
        "SELECT a.x, b.x, c.x FROM (VALUES (1), (2)) a (x) RIGHT JOIN (VALUES (2), (3)) b (x) ON a.x = b.x RIGHT JOIN (VALUES (3), (4), (2)) c (x) ON b.x = c.x ORDER BY c.x",
        "2 | 2 | 2 ; NULL | 3 | 3 ; NULL | NULL | 4",
    ),
    (
        "SELECT o.id, p.id, c.id FROM person o, person p RIGHT JOIN city c ON p.city = c.name WHERE o.age > 29 ORDER BY o.id, c.id",
        "1 | 1 | 10 ; 1 | 2 | 20 ; 1 | NULL | 30 ; 2 | 1 | 10 ; 2 | 2 | 20 ; 2 | NULL | 30",
    ),
    (
        "SELECT p.id, s.n FROM person p LEFT JOIN lives l ON l.src = p.id, LATERAL (SELECT l.src AS n) s ORDER BY p.id, l.dst",
        "1 | 1 ; 1 | 1 ; 2 | 2 ; 3 | NULL ; 4 | 4",
    ),
    (
        "SELECT p.id, s.n FROM person p JOIN lives l ON l.src = p.id, LATERAL (SELECT max(m.since) AS n FROM lives m WHERE m.src = l.src) s ORDER BY p.id, l.dst",
        "1 | 2002 ; 1 | 2002 ; 2 | 2003 ; 4 | 2004",
    ),
    (
        "SELECT p.id, q.id, c.id FROM person p LEFT JOIN lives l ON l.src = p.id LEFT JOIN (person q JOIN city c ON q.city = c.name) ON q.id = l.src ORDER BY p.id, l.dst",
        "1 | 1 | 10 ; 1 | 1 | 10 ; 2 | 2 | 20 ; 3 | NULL | NULL ; 4 | NULL | NULL",
    ),
    (
        "SELECT count(p), count(k) FROM person p FULL JOIN (VALUES ('oslo', 1), ('kyiv', 2)) k (city, n) USING (city)",
        "4 | 2",
    ),
    (
        "SELECT p.id FROM person p FULL JOIN city c ON p.city = c.name AND EXISTS (SELECT 1 FROM lives l WHERE l.src = p.id AND l.dst = c.id) ORDER BY p.id, c.id",
        "1 ; 2 ; 3 ; 4 ; NULL",
    ),
    (
        "SELECT c.id, (SELECT count(*) FROM person p RIGHT JOIN lives l ON l.src = p.id AND p.age > 29 WHERE l.dst = c.id AND p.id IS NULL) FROM city c ORDER BY c.id",
        "10 | 0 ; 20 | 0 ; 30 | 1",
    ),
    (
        "SELECT p.id, row_number() OVER (ORDER BY c.id NULLS LAST, p.id) FROM person p FULL JOIN city c ON p.city = c.name ORDER BY 2",
        "1 | 1 ; 2 | 2 ; NULL | 3 ; 3 | 4 ; 4 | 5",
    ),
    (
        "SELECT p.id, c.id FROM person p LEFT JOIN city c ON c.name IN (SELECT q.city FROM person q WHERE q.id = p.id) ORDER BY p.id, c.id",
        "1 | 10 ; 2 | 20 ; 3 | NULL ; 4 | NULL",
    ),
    (
        "SELECT p.id, c.id FROM person p LEFT JOIN city c ON p.id = (SELECT min(l.src) FROM lives l WHERE l.dst = c.id) ORDER BY p.id, c.id",
        "1 | 10 ; 1 | 20 ; 2 | NULL ; 3 | NULL ; 4 | 30",
    ),
    (
        "SELECT p.id, c.id FROM person p LEFT JOIN city c ON p.id NOT IN (SELECT l.src FROM lives l WHERE l.dst = c.id) ORDER BY p.id, c.id",
        "1 | 30 ; 2 | 10 ; 2 | 30 ; 3 | 10 ; 3 | 20 ; 3 | 30 ; 4 | 10 ; 4 | 20",
    ),
    (
        "SELECT p.id, c.id FROM person p RIGHT JOIN city c ON EXISTS (SELECT 1 FROM lives l WHERE l.src = p.id AND l.dst = c.id) AND p.age > 30 ORDER BY c.id, p.id",
        "NULL | 10 ; 2 | 20 ; NULL | 30",
    ),
];

#[test]
fn joins_keep_the_rows_that_postgresql_does() {
    let mut asked = Asked::default();
    for table in TABLES {
        asked.does(table);
    }
    for rows in ROWS {
        asked.changes(rows);
    }
    asked.agrees(ANSWERS);
}
