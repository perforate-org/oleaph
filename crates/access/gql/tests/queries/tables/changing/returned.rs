//! What `PostgreSQL` returns of a change when `RETURNING` asks a query of its own.

use super::super::people;
use crate::graph::asked::listed;

/// Changes, and the rows that `PostgreSQL` 16 returns for each, in the order of their text.
const ANSWERS: &[(&str, &str)] = &[
    (
        "INSERT INTO person (id, name, city) VALUES (5, 'eve', 'oslo') RETURNING name, (SELECT size FROM city c WHERE c.name = person.city)",
        "eve | 7",
    ),
    (
        "INSERT INTO person (id, name, city) VALUES (5, 'eve', 'oslo'), (6, 'fay', 'bern'), (7, 'gus', 'nowhere') RETURNING id, (SELECT size FROM city c WHERE c.name = person.city) AS size",
        "5 | 7 ; 6 | 1 ; 7 | NULL",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING (SELECT count(*) FROM person)",
        "4",
    ),
    (
        "INSERT INTO person (id, name) SELECT id + 100, name FROM city RETURNING id, (SELECT count(*) FROM person p WHERE p.id < person.id)",
        "110 | 4 ; 120 | 4 ; 130 | 4",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING EXISTS (SELECT 1 FROM person p WHERE p.id = 5), id IN (SELECT id FROM person), id > ALL (SELECT id FROM person)",
        "f | f | t",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING random() < 1, length(gen_random_uuid()::text)",
        "t | 36",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING ARRAY(SELECT name FROM city ORDER BY name)",
        "{bern,oslo,rome}",
    ),
    (
        "INSERT INTO lives (src, dst, since) VALUES (3, 30, 2020), (3, 10, 2021) RETURNING since, (SELECT name FROM person p WHERE p.id = src), (SELECT c.name FROM city c WHERE c.id = lives.dst)",
        "2020 | cid | bern ; 2021 | cid | oslo",
    ),
    (
        "INSERT INTO person (id, name) VALUES (1, 'x'), (5, 'y') ON CONFLICT (id) DO UPDATE SET name = excluded.name RETURNING id, name, (SELECT p.name FROM person p WHERE p.id = person.id)",
        "1 | x | ann ; 5 | y | NULL",
    ),
    (
        "INSERT INTO person (id, name) VALUES (1, 'x'), (5, 'y') ON CONFLICT (id) DO NOTHING RETURNING id, (SELECT count(*) FROM lives WHERE src < person.id)",
        "5 | 4",
    ),
    (
        "UPDATE person SET age = 1 WHERE id < 3 RETURNING id, age, (SELECT sum(age) FROM person)",
        "1 | 1 | 96 ; 2 | 1 | 96",
    ),
    (
        "UPDATE person SET city = 'bern' WHERE id < 3 RETURNING id, (SELECT size FROM city c WHERE c.name = person.city)",
        "1 | 1 ; 2 | 1",
    ),
    (
        "UPDATE person SET age = age + 1 RETURNING id, (SELECT p.age FROM person p WHERE p.id = person.id), age",
        "1 | 30 | 31 ; 2 | 41 | 42 ; 3 | NULL | NULL ; 4 | 25 | 26",
    ),
    (
        "UPDATE person SET age = c.size FROM city c WHERE c.name = person.city RETURNING person.id, c.name, (SELECT count(*) FROM lives l WHERE l.dst = c.id)",
        "1 | oslo | 1 ; 2 | rome | 2",
    ),
    (
        "UPDATE person SET age = c.size FROM city c WHERE c.name = person.city RETURNING person.id, (SELECT l.since FROM lives l WHERE l.dst = c.id AND l.src = person.id)",
        "1 | 2001 ; 2 | 2003",
    ),
    (
        "UPDATE person SET age = q.id FROM person q WHERE q.id = person.id + 1 RETURNING person.id, person.age, q.age, (SELECT q.age), (SELECT max(p.id) FROM person p WHERE p.age <= q.age)",
        "1 | 2 | 41 | 41 | 4 ; 2 | 3 | NULL | NULL | NULL ; 3 | 4 | 25 | 25 | 4",
    ),
    (
        "UPDATE person SET age = 0 FROM city c RETURNING person.id, (SELECT c.id > 0), random() < 1",
        "1 | t | t ; 2 | t | t ; 3 | t | t ; 4 | t | t",
    ),
    (
        "UPDATE person SET age = 0 FROM city c RETURNING person.id, (SELECT max(size) FROM city)",
        "1 | 7 ; 2 | 7 ; 3 | 7 ; 4 | 7",
    ),
    (
        "UPDATE lives SET since = since + 1 RETURNING since, (SELECT name FROM person WHERE id = src)",
        "2002 | ann ; 2003 | ann ; 2004 | bob ; 2005 | dan",
    ),
    (
        "UPDATE person SET age = 5 WHERE id = 1 RETURNING (SELECT count(*) FROM person p WHERE p.age = person.age), (SELECT person.age + 1)",
        "0 | 6",
    ),
    (
        "DELETE FROM lives RETURNING since, (SELECT name FROM city WHERE id = dst)",
        "2001 | oslo ; 2002 | rome ; 2003 | rome ; 2004 | bern",
    ),
    (
        "DELETE FROM lives WHERE src = 1 RETURNING since, (SELECT count(*) FROM lives)",
        "2001 | 4 ; 2002 | 4",
    ),
    (
        "DELETE FROM lives USING person p WHERE p.id = lives.src AND p.age > 28 RETURNING since, p.name, (SELECT c.name FROM city c WHERE c.name = p.city), random() < 1",
        "2001 | ann | oslo | t ; 2002 | ann | oslo | t ; 2003 | bob | rome | t",
    ),
    (
        "DELETE FROM lives USING city c RETURNING since, (SELECT c.id > 0)",
        "2001 | t ; 2002 | t ; 2003 | t ; 2004 | t",
    ),
    (
        "DELETE FROM person WHERE id = 3 RETURNING name, (SELECT name FROM person p WHERE p.id = person.id), (SELECT count(*) FROM person)",
        "cid | cid | 4",
    ),
    (
        "WITH a AS (UPDATE person SET age = 7 WHERE id = 1 RETURNING id, (SELECT size FROM city WHERE name = person.city) AS size) SELECT id, size FROM a",
        "1 | 7",
    ),
    (
        "WITH a AS (UPDATE person SET age = 7 WHERE id = 1 RETURNING id) INSERT INTO city (id, name) SELECT 90, 'z' FROM a RETURNING id, (SELECT age FROM person WHERE id = 1), (SELECT a.id FROM a)",
        "90 | 30 | 1",
    ),
    (
        "UPDATE person SET age = 0 WHERE id > 90 RETURNING id, (SELECT max(id) FROM city)",
        "",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING CASE WHEN id = 5 THEN (SELECT max(id) FROM city) ELSE 0 END AS top, coalesce((SELECT name FROM city WHERE id = 99), 'none') AS none",
        "30 | none",
    ),
    (
        "UPDATE person SET name = upper(name) WHERE id = 1 RETURNING (SELECT string_agg(name, ',' ORDER BY id) FROM person)",
        "ann,bob,cid,dan",
    ),
    (
        "UPDATE person SET age = 0 FROM city c LEFT JOIN lives l ON l.dst = c.id AND l.since > 2002 WHERE c.name = person.city RETURNING person.id, c.name, l.since, (SELECT count(*) FROM city d WHERE d.id <= l.dst), to_jsonb(l) IS NULL",
        "1 | oslo | NULL | 0 | t ; 2 | rome | 2003 | 2 | f",
    ),
    (
        "UPDATE person SET age = 0 FROM city c WHERE c.name = person.city RETURNING *, (SELECT count(*) FROM lives WHERE dst = c.id)",
        "1 | ann | 0 | oslo | 10 | oslo | 7 | 1 ; 2 | bob | 0 | rome | 20 | rome | NULL | 2",
    ),
    (
        "UPDATE person SET age = 9 WHERE id = 2 RETURNING person.*, to_jsonb(person) ->> 'age', (SELECT to_jsonb(person) ->> 'age')",
        "2 | bob | 9 | rome | 9 | 9",
    ),
    (
        "UPDATE person SET age = 9 FROM (SELECT id, max(size) AS top FROM city GROUP BY id) q WHERE q.id = person.id * 10 RETURNING person.id, q.top, (SELECT count(*) FROM city WHERE size < q.top)",
        "1 | 7 | 1 ; 2 | NULL | 0 ; 3 | 1 | 0",
    ),
    (
        "WITH a AS (SELECT id FROM city WHERE size > 1) UPDATE person SET age = 3 WHERE id = 1 RETURNING id, (SELECT count(*) FROM a), age",
        "1 | 1 | 3",
    ),
    (
        "WITH a AS (INSERT INTO city (id, name) VALUES (91, 'y') RETURNING id), b AS (DELETE FROM person WHERE id = 3 RETURNING name, (SELECT count(*) FROM city) AS n) SELECT a.id, b.name, b.n FROM a, b",
        "91 | cid | 3",
    ),
    (
        "INSERT INTO city (id, name) VALUES (92, 'x') RETURNING id AS a, id AS a, (SELECT 1) AS a",
        "92 | 92 | 1",
    ),
    (
        "UPDATE person SET age = NULL WHERE id = 1 RETURNING age, (SELECT age IS NULL), (SELECT age FROM person p WHERE p.id = 1)",
        "NULL | t | 30",
    ),
    (
        "DELETE FROM lives USING city c WHERE c.id = lives.dst RETURNING since, (SELECT x.name FROM (SELECT name FROM city WHERE id = c.id) x)",
        "2001 | oslo ; 2002 | rome ; 2003 | rome ; 2004 | bern",
    ),
];

#[test]
fn a_change_returns_what_is_asked_beside_it_as_in_postgresql() {
    for (change, returned) in ANSWERS {
        let mut rows = listed(&people().returned(change));
        rows.sort();
        assert_eq!(rows.join(" ; "), *returned, "{change}");
    }
}
