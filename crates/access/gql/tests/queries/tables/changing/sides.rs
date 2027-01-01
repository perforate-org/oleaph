//! What `PostgreSQL` returns of the rows as they were before a change, and as they are after it.

use super::super::people as tables;
use crate::graph::asked::listed;

/// Changes, and the rows that `PostgreSQL` 18 returns for each, in the order of their text.
const ANSWERS: &[(&str, &str)] = &[
    (
        "UPDATE person SET age = 1 WHERE ctid IN (SELECT p.ctid FROM person p JOIN city c ON c.name = p.city WHERE c.size = 7) RETURNING id, age",
        "1 | 1",
    ),
    (
        "UPDATE person SET age = age + 1 WHERE id < 4 RETURNING id, old.age, new.age, age",
        "1 | 30 | 31 | 31 ; 2 | 41 | 42 | 42 ; 3 | NULL | NULL | NULL",
    ),
    (
        "UPDATE person SET age = 1, name = upper(name) WHERE id = 1 RETURNING old.*, new.*",
        "1 | ann | 30 | oslo | 1 | ANN | 1 | oslo",
    ),
    (
        "UPDATE person SET age = 1, name = upper(name) WHERE id = 1 RETURNING *, old.name",
        "1 | ANN | 1 | oslo | ann",
    ),
    (
        "UPDATE person SET age = 7 WHERE id = 1 RETURNING WITH (OLD AS o, NEW AS n) o.age, n.age, n.age - o.age AS more",
        "30 | 7 | -23",
    ),
    (
        "UPDATE person SET age = 7 WHERE id = 1 RETURNING WITH (OLD AS before) before.age, new.age",
        "30 | 7",
    ),
    (
        "UPDATE person SET age = c.size FROM city c WHERE c.name = person.city RETURNING person.id, old.age, new.age, c.size",
        "1 | 30 | 7 | 7 ; 2 | 41 | NULL | NULL",
    ),
    (
        "UPDATE person AS old SET age = 1 WHERE id = 1 RETURNING old.age",
        "1",
    ),
    (
        "UPDATE person SET age = 1 FROM (VALUES (5)) old(age) WHERE id = 1 RETURNING old.age, new.age",
        "5 | 1",
    ),
    (
        "UPDATE person SET age = 1 WHERE id = 1 RETURNING (SELECT count(*) FROM person p WHERE p.age <= old.age), old.age, new.age",
        "2 | 30 | 1",
    ),
    (
        "UPDATE person SET age = 1 WHERE id = 1 RETURNING (SELECT new.age + old.age)",
        "31",
    ),
    (
        "UPDATE person SET city = 'bern' WHERE id = 1 RETURNING (SELECT size FROM city c WHERE c.name = old.city), (SELECT size FROM city c WHERE c.name = new.city)",
        "7 | 1",
    ),
    (
        "UPDATE person SET age = 3 WHERE id = 1 RETURNING old IS NULL, new IS NOT NULL, old.age IS DISTINCT FROM new.age",
        "f | t | t",
    ),
    (
        "UPDATE person SET age = 3 WHERE id = 3 RETURNING coalesce(old.age, 0), CASE WHEN old.age IS NULL THEN 'set' ELSE 'kept' END",
        "0 | set",
    ),
    (
        "UPDATE lives SET since = since + 1 WHERE src = 1 RETURNING old.since, new.since, old.dst",
        "2001 | 2002 | 10 ; 2002 | 2003 | 20",
    ),
    (
        "UPDATE person SET age = 3 WHERE id = 1 RETURNING to_jsonb(old) - 'name'",
        "{\"id\": 1, \"age\": 30, \"city\": \"oslo\"}",
    ),
    (
        "UPDATE person SET age = 3 WHERE id = 1 RETURNING old, new",
        "(1,ann,30,oslo) | (1,ann,3,oslo)",
    ),
    (
        "DELETE FROM person WHERE id = 3 RETURNING old.name, new.name, name, new IS NULL, old IS NULL",
        "cid | NULL | cid | t | f",
    ),
    (
        "DELETE FROM person WHERE id = 3 RETURNING old.*, new.*",
        "3 | cid | NULL | pisa | NULL | NULL | NULL | NULL",
    ),
    (
        "DELETE FROM lives USING person p WHERE p.id = lives.src AND p.age > 40 RETURNING old.since, new.since, p.name",
        "2003 | NULL | bob",
    ),
    (
        "INSERT INTO person VALUES (5, 'eve', 9, 'oslo') RETURNING old.age, new.age, old.id, new.*",
        "NULL | 9 | NULL | 5 | eve | 9 | oslo",
    ),
    (
        "INSERT INTO person (id, name) VALUES (5, 'eve') RETURNING old IS NULL, new.name, (SELECT count(*) FROM person p WHERE p.id < new.id)",
        "t | eve | 4",
    ),
    (
        "INSERT INTO lives (src, dst, since) VALUES (3, 30, 2020) RETURNING old.since, new.since",
        "NULL | 2020",
    ),
    (
        "INSERT INTO person (id, age) VALUES (1, 8), (5, 9) ON CONFLICT (id) DO UPDATE SET age = excluded.age RETURNING id, old.age, new.age",
        "1 | 30 | 8 ; 5 | NULL | 9",
    ),
    (
        "INSERT INTO person (id, age) VALUES (1, 8), (5, 9) ON CONFLICT (id) DO UPDATE SET age = excluded.age + person.age RETURNING id, old.name, old.age, new.name, new.age, age",
        "1 | ann | 30 | ann | 38 | 38 ; 5 | NULL | NULL | NULL | 9 | 9",
    ),
    (
        "INSERT INTO person (id, age) VALUES (1, 8), (2, 9) ON CONFLICT (id) DO UPDATE SET age = excluded.age WHERE person.age > 30 RETURNING id, old.age, new.age",
        "2 | 41 | 9",
    ),
    (
        "INSERT INTO person (id, age) VALUES (1, 8), (5, 9) ON CONFLICT (id) DO NOTHING RETURNING id, old.age, new.age",
        "5 | NULL | 9",
    ),
    (
        "INSERT INTO person (id, age) VALUES (1, 8) ON CONFLICT (id) DO UPDATE SET age = excluded.age RETURNING (SELECT count(*) FROM person p WHERE p.age <= old.age), new.age",
        "2 | 8",
    ),
    (
        "INSERT INTO person (id, age) SELECT id / 10, size FROM city WHERE id < 30 ON CONFLICT (id) DO UPDATE SET age = excluded.age RETURNING old.age, new.age",
        "30 | 7 ; 41 | NULL",
    ),
    (
        "MERGE INTO person USING (VALUES (3, 8), (7, 9)) v(i, x) ON person.id = v.i WHEN MATCHED THEN UPDATE SET age = x WHEN NOT MATCHED THEN INSERT (id, age) VALUES (i, x) RETURNING merge_action(), old.id, old.age, new.id, new.age",
        "INSERT | NULL | NULL | 7 | 9 ; UPDATE | 3 | NULL | 3 | 8",
    ),
    (
        "MERGE INTO person USING (VALUES (3, 8), (2, 9), (7, 1)) v(i, x) ON person.id = v.i WHEN MATCHED AND i = 3 THEN DELETE WHEN MATCHED THEN UPDATE SET age = x WHEN NOT MATCHED THEN INSERT (id, age) VALUES (i, x) RETURNING merge_action(), old.age, new.age, x",
        "DELETE | NULL | NULL | 8 ; INSERT | NULL | 1 | 1 ; UPDATE | 41 | 9 | 9",
    ),
    (
        "MERGE INTO person USING (VALUES (3, 8), (7, 1)) v(i, x) ON person.id = v.i WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT (id, age) VALUES (i, x) RETURNING merge_action(), old IS NULL, new IS NULL",
        "DELETE | f | t ; INSERT | t | f",
    ),
    (
        "WITH gone AS (UPDATE person SET age = 5 WHERE id < 3 RETURNING old.age AS was, new.age AS now) SELECT sum(was), sum(now) FROM gone",
        "71 | 10",
    ),
];

/// Changes that are refused, as they are by `PostgreSQL` 18.
const REFUSED: &[(&str, &str)] = &[
    (
        "UPDATE person SET age = 1 RETURNING WITH (OLD AS person) age",
        "specified more than once",
    ),
    (
        "UPDATE person SET age = 1 RETURNING WITH (OLD AS o, NEW AS o) age",
        "specified more than once",
    ),
    (
        "UPDATE person SET age = 1 RETURNING WITH (OLD AS o) old.age",
        "missing FROM-clause entry for table \"old\"",
    ),
    (
        "UPDATE person SET age = old.age + 1 RETURNING age",
        "missing FROM-clause entry for table \"old\"",
    ),
    (
        "UPDATE person SET age = 1 WHERE old.age = 30 RETURNING age",
        "missing FROM-clause entry for table \"old\"",
    ),
];

#[test]
fn a_change_returns_rows_as_they_were_and_as_they_are() {
    for (text, wanted) in ANSWERS {
        let mut rows = listed(&tables().returned(text));
        rows.sort();
        assert_eq!(rows.join(" ; "), *wanted, "{text}");
    }
}

#[test]
fn a_side_is_read_only_where_there_is_one() {
    for (text, why) in REFUSED {
        tables().change_fails(text, why);
    }
}
