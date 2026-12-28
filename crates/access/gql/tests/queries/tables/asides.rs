//! What `PostgreSQL` does with the changes that `WITH` names beside a statement.

use std::collections::BTreeSet;

use super::people;
use crate::graph::asked::{Asked, listed};

/// Changes, the rows that `PostgreSQL` 16 returns for each, and those of the tables that go and
/// come with it, all of them in the order of their text.
const ANSWERS: &[(&str, &str, &str)] = &[
    (
        "WITH ins AS (INSERT INTO city (id, name, size) VALUES (10, 'x', 9) ON CONFLICT (id) DO NOTHING RETURNING id, name) SELECT id, name FROM ins UNION ALL SELECT id, name FROM city WHERE id = 10",
        "10 | oslo",
        "",
    ),
    (
        "WITH ins AS (INSERT INTO city (id, name, size) VALUES (77, 'new', 9) ON CONFLICT (id) DO NOTHING RETURNING id, name) SELECT id, name FROM ins UNION ALL SELECT id, name FROM city WHERE id = 77",
        "77 | new",
        "+ city 77 | new | 9",
    ),
    (
        "WITH up AS (UPDATE city SET size = 99 WHERE id = 10 RETURNING *) INSERT INTO city (id, name, size) SELECT 10, 'q', 1 WHERE NOT EXISTS (SELECT 1 FROM up)",
        "",
        "+ city 10 | oslo | 99 ; - city 10 | oslo | 7",
    ),
    (
        "WITH up AS (UPDATE city SET size = 99 WHERE id = 78 RETURNING *) INSERT INTO city (id, name, size) SELECT 78, 'q', 1 WHERE NOT EXISTS (SELECT 1 FROM up) RETURNING *",
        "78 | q | 1",
        "+ city 78 | q | 1",
    ),
    (
        "WITH d AS (DELETE FROM lives WHERE since > 2002 RETURNING *) INSERT INTO city (id, name, size) SELECT 1000 + row_number() OVER (ORDER BY src, dst), 'gone', since FROM d",
        "",
        "+ city 1001 | gone | 2003 ; + city 1002 | gone | 2004 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH up AS (UPDATE person SET age = age + 100 RETURNING id, age) SELECT p.id, p.age, up.age FROM person p JOIN up ON up.id = p.id WHERE p.age > 25",
        "1 | 30 | 130 ; 2 | 41 | 141",
        "+ person 1 | ann | 130 | oslo ; + person 2 | bob | 141 | rome ; + person 4 | dan | 125 | NULL ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH a AS (UPDATE person SET age = 1 RETURNING id), b AS (SELECT sum(age) AS s FROM person) SELECT s, count(*) FROM a, b GROUP BY s",
        "96 | 4",
        "+ person 1 | ann | 1 | oslo ; + person 2 | bob | 1 | rome ; + person 3 | cid | 1 | pisa ; + person 4 | dan | 1 | NULL ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome ; - person 3 | cid | NULL | pisa ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH d AS (DELETE FROM lives RETURNING src) SELECT src FROM d LIMIT 0",
        "",
        "- lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH d AS (DELETE FROM lives) SELECT count(*) FROM lives",
        "4",
        "- lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH p AS (INSERT INTO person (id, name, age, city) VALUES (50, 'zed', 3, 'oslo') RETURNING id), c AS (INSERT INTO city (id, name, size) VALUES (60, 'zc', 1) RETURNING id) INSERT INTO lives (src, dst, since) SELECT p.id, c.id, 7 FROM p, c RETURNING *",
        "50 | 60 | 7",
        "+ city 60 | zc | 1 ; + lives 50 | 60 | 7 ; + person 50 | zed | 3 | oslo",
    ),
    (
        "WITH a AS (UPDATE person SET age = 5 WHERE id = 1 RETURNING id, age), b AS (UPDATE city SET size = a.age FROM a WHERE city.id = 10 RETURNING size) SELECT a.id, b.size FROM a, b",
        "1 | 5",
        "+ city 10 | oslo | 5 ; + person 1 | ann | 5 | oslo ; - city 10 | oslo | 7 ; - person 1 | ann | 30 | oslo",
    ),
    (
        "WITH a(x, y) AS (UPDATE person SET age = age * 2 RETURNING id, age) SELECT x, y FROM a WHERE y > 50 ORDER BY x",
        "1 | 60 ; 2 | 82",
        "+ person 1 | ann | 60 | oslo ; + person 2 | bob | 82 | rome ; + person 4 | dan | 50 | NULL ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH u AS (UPDATE person SET age = 0 WHERE id < 3) UPDATE city SET size = 0 WHERE size IS NULL",
        "",
        "+ city 20 | rome | 0 ; + person 1 | ann | 0 | oslo ; + person 2 | bob | 0 | rome ; - city 20 | rome | NULL ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome",
    ),
    (
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3), i AS (INSERT INTO city (id, name, size) SELECT 900 + n, 'r', n FROM t RETURNING id) SELECT * FROM i, t WHERE i.id = 900 + t.n",
        "901 | 1 ; 902 | 2 ; 903 | 3",
        "+ city 901 | r | 1 ; + city 902 | r | 2 ; + city 903 | r | 3",
    ),
    (
        "WITH i AS (INSERT INTO city (id, name, size) VALUES (10, 'x', 9) ON CONFLICT (id) DO UPDATE SET size = city.size + 1 RETURNING id, size) SELECT i.size, c.size FROM i JOIN city c USING (id)",
        "8 | 7",
        "+ city 10 | oslo | 8 ; - city 10 | oslo | 7",
    ),
    (
        "WITH i AS (INSERT INTO city (id, name, size) VALUES (20, 'x', 9), (40, 'y', 2) ON CONFLICT (id) DO UPDATE SET size = (SELECT count(*) FROM lives l WHERE l.dst = city.id) + excluded.size RETURNING id, name, size) SELECT * FROM i ORDER BY id",
        "20 | rome | 11 ; 40 | y | 2",
        "+ city 20 | rome | 11 ; + city 40 | y | 2 ; - city 20 | rome | NULL",
    ),
    (
        "WITH i AS (INSERT INTO city (id, name, size) VALUES (10, 'x', 9), (30, 'y', 2) ON CONFLICT (id) DO UPDATE SET (name, size) = (SELECT c.name, c.size + excluded.size FROM city c WHERE c.id = 10) WHERE city.size < (SELECT max(c.size) FROM city c) RETURNING id, name, size) SELECT * FROM i ORDER BY id",
        "30 | oslo | 9",
        "+ city 30 | oslo | 9 ; - city 30 | bern | 1",
    ),
    (
        "WITH d AS (DELETE FROM lives WHERE src = 1 RETURNING *) INSERT INTO lives (src, dst, since) SELECT 3, dst, since + 1 FROM d ON CONFLICT DO NOTHING RETURNING *",
        "3 | 10 | 2002 ; 3 | 20 | 2003",
        "+ lives 3 | 10 | 2002 ; + lives 3 | 20 | 2003 ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002",
    ),
    (
        "WITH d AS (DELETE FROM lives WHERE src = 1 RETURNING *), e AS (DELETE FROM person WHERE id IN (SELECT src FROM d) RETURNING name) SELECT * FROM e",
        "ann",
        "- lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - person 1 | ann | 30 | oslo",
    ),
    (
        "WITH a AS (UPDATE person SET city = 'x' WHERE id = 1 RETURNING *), b AS (UPDATE person SET city = 'y' WHERE city = 'x' RETURNING *) SELECT count(*) FROM b, a",
        "0",
        "+ person 1 | ann | 30 | x ; - person 1 | ann | 30 | oslo",
    ),
    (
        "WITH a AS (INSERT INTO person (id, name, age) VALUES (90, 'n', 1) RETURNING *) UPDATE person SET age = 0 RETURNING id",
        "1 ; 2 ; 3 ; 4",
        "+ person 1 | ann | 0 | oslo ; + person 2 | bob | 0 | rome ; + person 3 | cid | 0 | pisa ; + person 4 | dan | 0 | NULL ; + person 90 | n | 1 | NULL ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome ; - person 3 | cid | NULL | pisa ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH a AS (INSERT INTO lives (src, dst, since) VALUES (3, 30, 1) RETURNING src) SELECT l.src, l.dst FROM lives l, a",
        "1 | 10 ; 1 | 20 ; 2 | 20 ; 4 | 30",
        "+ lives 3 | 30 | 1",
    ),
    (
        "WITH a AS (UPDATE lives SET since = 0 RETURNING src, since) SELECT l.src, l.since, a.since FROM lives l JOIN a ON a.src = l.src WHERE l.src > 1",
        "2 | 2003 | 0 ; 4 | 2004 | 0",
        "+ lives 1 | 10 | 0 ; + lives 1 | 20 | 0 ; + lives 2 | 20 | 0 ; + lives 4 | 30 | 0 ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH a AS (UPDATE city SET name = upper(name) RETURNING id, name) SELECT p.name, c.name, a.name FROM person p JOIN lives l ON l.src = p.id JOIN city c ON c.id = l.dst JOIN a ON a.id = c.id",
        "ann | oslo | OSLO ; ann | rome | ROME ; bob | rome | ROME ; dan | bern | BERN",
        "+ city 10 | OSLO | 7 ; + city 20 | ROME | NULL ; + city 30 | BERN | 1 ; - city 10 | oslo | 7 ; - city 20 | rome | NULL ; - city 30 | bern | 1",
    ),
    (
        "WITH a AS (UPDATE city SET size = 1 RETURNING id), b AS (SELECT * FROM a WHERE id > 10), c AS (INSERT INTO city (id, name) SELECT id + 1000, 'c' FROM b RETURNING id) SELECT a.id, c.id FROM a LEFT JOIN c ON c.id = a.id + 1000",
        "10 | NULL ; 20 | 1020 ; 30 | 1030",
        "+ city 10 | oslo | 1 ; + city 1020 | c | NULL ; + city 1030 | c | NULL ; + city 20 | rome | 1 ; - city 10 | oslo | 7 ; - city 20 | rome | NULL",
    ),
    (
        "WITH a AS (DELETE FROM lives RETURNING dst) SELECT c.name FROM city c WHERE c.id IN (SELECT dst FROM a) AND EXISTS (SELECT 1 FROM lives l WHERE l.dst = c.id)",
        "bern ; oslo ; rome",
        "- lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH a AS (DELETE FROM lives RETURNING dst) DELETE FROM city WHERE id IN (SELECT dst FROM a) RETURNING id",
        "10 ; 20 ; 30",
        "- city 10 | oslo | 7 ; - city 20 | rome | NULL ; - city 30 | bern | 1 ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
];

/// All rows of the tables, each after the name of its own.
fn kept(asked: &Asked) -> BTreeSet<String> {
    let tables = [
        ("person", "id, name, age, city"),
        ("city", "id, name, size"),
        ("lives", "src, dst, since"),
    ];
    let rows = tables.iter().flat_map(|(table, columns)| {
        let rows = listed(&asked.sql(&format!("SELECT {columns} FROM {table} ORDER BY {columns}")));
        rows.into_iter().map(move |row| format!("{table} {row}"))
    });
    rows.collect()
}

//= docs/tables.md#insert-or-update
//# Each reads the data as it was before the whole statement, and learns of the
//# others' changes only from the rows they return.
#[test]
fn changes_beside_a_statement_do_what_postgresql_has_them_do() {
    for (text, returned, changed) in ANSWERS {
        let mut asked = people();
        let before = kept(&asked);
        let mut rows = listed(&asked.returned(text));
        rows.sort();
        assert_eq!(rows.join(" ; "), *returned, "{text}");
        let after = kept(&asked);
        let gone = before.difference(&after).map(|row| format!("- {row}"));
        let new = after.difference(&before).map(|row| format!("+ {row}"));
        let shift: BTreeSet<_> = gone.chain(new).collect();
        let shift: Vec<_> = shift.into_iter().collect();
        assert_eq!(shift.join(" ; "), *changed, "{text}");
    }
}

#[test]
fn a_change_beside_another_that_cannot_be_made_undoes_it() {
    let mut asked = people();
    let before = kept(&asked);
    let taken =
        "WITH a AS (DELETE FROM lives), b AS (INSERT INTO city (id) VALUES (8), (8)) SELECT 1";
    asked.change_fails(taken, "only one may");
    let unnamed = "WITH a AS (DELETE FROM lives) SELECT * FROM a";
    asked.change_fails(unnamed, "does not have a RETURNING clause");
    // A row is made of a node that is there, beside a statement too.
    let of_none = "WITH a AS (INSERT INTO city (_id, id) VALUES (NULL, 8)) SELECT 1";
    asked.change_fails(of_none, "no node outside the table");
    assert_eq!(kept(&asked), before);
}

#[test]
fn the_next_statement_sees_what_was_changed_beside_the_one_before() {
    let mut asked = people();
    asked
        .all(&[
            "WITH a AS (UPDATE city SET size = 50 RETURNING id) SELECT count(*) FROM a",
            "WITH a AS (UPDATE city SET size = size + 1 RETURNING id, size) \
             UPDATE city SET name = a.size::text || city.size::text FROM a \
             WHERE a.id = city.id AND false",
            "WITH a AS (DELETE FROM lives) UPDATE city SET size = size * 2",
        ])
        .unwrap();
    asked.agrees(&[
        ("SELECT DISTINCT size FROM city", "102"),
        ("SELECT count(*) FROM lives", "0"),
    ]);
}

#[test]
fn a_change_beside_a_statement_reads_nothing_twice() {
    let fetched = |text: &str| {
        let mut asked = people();
        let before = asked.held().fetched();
        let _rows = asked.returned(text);
        asked.held().fetched() - before
    };
    let alone = "UPDATE person SET age = age + 1 WHERE name = 'ann' RETURNING id, age";
    let beside = format!("WITH a AS ({alone}) SELECT p.age, a.age FROM a, person p");
    assert_eq!(fetched(&beside), fetched(alone));
    // What was found as it was before is known once the statement changed
    // something itself.
    let other = "UPDATE lives SET since = since + 1 WHERE since > 2001 RETURNING since";
    let both = format!("WITH a AS ({alone}) {other}");
    assert_eq!(fetched(&both), fetched(alone) + fetched(other));
}
