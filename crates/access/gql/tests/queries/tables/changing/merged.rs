//! What `PostgreSQL` does with `MERGE`.

use super::super::people;
use super::{done_as_said, kept};

/// Statements, the rows that `PostgreSQL` 18 returns for each, and those of the tables that go and
/// come with it, all of them in the order of their text.
const ANSWERS: &[(&str, &str, &str)] = &[
    (
        "MERGE INTO city c USING (VALUES (10, 'osl', 8), (40, 'pisa', 3)) AS n(id, name, size) ON c.id = n.id WHEN MATCHED THEN UPDATE SET name = n.name, size = c.size + n.size WHEN NOT MATCHED THEN INSERT (id, name, size) VALUES (n.id, n.name, n.size) RETURNING merge_action(), c.*",
        "INSERT | 40 | pisa | 3 ; UPDATE | 10 | osl | 15",
        "+ city 10 | osl | 15 ; + city 40 | pisa | 3 ; - city 10 | oslo | 7",
    ),
    (
        "MERGE INTO city c USING (VALUES (10, 'osl', 8), (40, 'pisa', 3)) AS n(id, name, size) ON c.id = n.id WHEN MATCHED THEN UPDATE SET name = n.name, size = c.size + n.size WHEN NOT MATCHED THEN INSERT (id, name, size) VALUES (n.id, n.name, n.size) RETURNING *",
        "10 | osl | 8 | 10 | osl | 15 ; 40 | pisa | 3 | 40 | pisa | 3",
        "+ city 10 | osl | 15 ; + city 40 | pisa | 3 ; - city 10 | oslo | 7",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city USING person p ON city.name = p.city WHEN MATCHED AND p.age > 35 THEN DELETE WHEN MATCHED THEN UPDATE SET size = p.age WHEN NOT MATCHED AND p.city IS NOT NULL THEN INSERT VALUES (p.id + 100, p.city, p.age) RETURNING merge_action() AS done, city.id, p.name, city.size",
        "DELETE | 20 | bob | NULL ; INSERT | 103 | cid | NULL ; UPDATE | 10 | ann | 30",
        "+ city 10 | oslo | 30 ; + city 103 | pisa | NULL ; - city 10 | oslo | 7 ; - city 20 | rome | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city AS c USING person AS p ON c.name = p.city WHEN MATCHED AND p.age = 30 THEN DO NOTHING WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN DO NOTHING RETURNING *",
        "2 | bob | 41 | rome | 20 | rome | NULL",
        "- city 20 | rome | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city c USING person p ON c.name = p.city WHEN NOT MATCHED BY SOURCE THEN DELETE RETURNING merge_action(), c.id, p.id",
        "DELETE | 30 | NULL",
        "- city 30 | bern | 1 ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city c USING person p ON c.name = p.city WHEN NOT MATCHED BY SOURCE AND c.size > 5 THEN DELETE WHEN NOT MATCHED BY SOURCE THEN UPDATE SET name = upper(c.name) WHEN NOT MATCHED BY TARGET THEN INSERT (id, name) VALUES (p.id, p.name) WHEN MATCHED THEN UPDATE SET size = coalesce(size, 0) + 1 RETURNING merge_action(), c.id, c.name, c.size, p.id, p.name",
        "INSERT | 3 | cid | NULL | 3 | cid ; INSERT | 4 | dan | NULL | 4 | dan ; UPDATE | 10 | oslo | 8 | 1 | ann ; UPDATE | 20 | rome | 1 | 2 | bob ; UPDATE | 30 | BERN | 1 | NULL | NULL",
        "+ city 10 | oslo | 8 ; + city 20 | rome | 1 ; + city 3 | cid | NULL ; + city 30 | BERN | 1 ; + city 4 | dan | NULL ; - city 10 | oslo | 7 ; - city 20 | rome | NULL ; - city 30 | bern | 1 ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city c USING person p ON c.name = p.city WHEN NOT MATCHED BY SOURCE THEN DO NOTHING WHEN MATCHED THEN DELETE RETURNING c.id",
        "10 ; 20",
        "- city 10 | oslo | 7 ; - city 20 | rome | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "MERGE INTO person p USING (SELECT city, count(*) AS n FROM person GROUP BY city) s ON p.city = s.city WHEN MATCHED THEN UPDATE SET age = s.n RETURNING p.id, p.age, s.n",
        "1 | 1 | 1 ; 2 | 1 | 1 ; 3 | 1 | 1",
        "+ person 1 | ann | 1 | oslo ; + person 2 | bob | 1 | rome ; + person 3 | cid | 1 | pisa ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome ; - person 3 | cid | NULL | pisa",
    ),
    (
        "MERGE INTO person p USING city c ON p.city = c.name AND c.size > 5 WHEN MATCHED THEN UPDATE SET (age, name) = (c.size, upper(p.name)), city = DEFAULT",
        "",
        "+ person 1 | ANN | 7 | NULL ; - person 1 | ann | 30 | oslo",
    ),
    (
        "MERGE INTO person p USING city c ON p.city = c.name WHEN MATCHED THEN UPDATE SET age = (SELECT max(since) FROM lives WHERE lives.dst = c.id) RETURNING p.id, age, (SELECT count(*) FROM person), (SELECT merge_action())",
        "1 | 2001 | 4 | UPDATE ; 2 | 2003 | 4 | UPDATE",
        "+ person 1 | ann | 2001 | oslo ; + person 2 | bob | 2003 | rome ; - person 1 | ann | 30 | oslo ; - person 2 | bob | 41 | rome",
    ),
    (
        "MERGE INTO person p USING (SELECT 1 AS id) s ON false WHEN NOT MATCHED THEN INSERT (id, name) VALUES (90, 'zoe') RETURNING *",
        "1 | 90 | zoe | NULL | NULL",
        "+ person 90 | zoe | NULL | NULL",
    ),
    (
        "MERGE INTO person p USING (SELECT 1 AS id WHERE false) s ON true WHEN NOT MATCHED THEN INSERT (id, name) VALUES (90, 'zoe') RETURNING *",
        "",
        "",
    ),
    (
        "MERGE INTO person p USING person q ON p.id = q.id + 1 WHEN MATCHED THEN UPDATE SET name = q.name WHEN NOT MATCHED THEN DO NOTHING RETURNING p.id, p.name, q.name",
        "2 | ann | ann ; 3 | bob | bob ; 4 | cid | cid",
        "+ person 2 | ann | 41 | rome ; + person 3 | bob | NULL | pisa ; + person 4 | cid | 25 | NULL ; - person 2 | bob | 41 | rome ; - person 3 | cid | NULL | pisa ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH gone AS (DELETE FROM lives), n AS (SELECT id, size FROM city WHERE size > 0) MERGE INTO person p USING n ON n.size > p.age - 20 AND p.id = 4 WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT (id, age) VALUES (n.id, n.size) RETURNING merge_action(), p.id",
        "DELETE | 4 ; INSERT | 30",
        "+ person 30 | NULL | 1 | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004 ; - person 4 | dan | 25 | NULL",
    ),
    (
        "WITH gone AS (DELETE FROM lives), m AS (MERGE INTO city c USING person p ON c.name = p.city WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT (id, name) VALUES (p.id, p.city) RETURNING merge_action() AS a, c.id) SELECT a, count(*), sum(id) FROM m GROUP BY a",
        "DELETE | 2 | 30 ; INSERT | 2 | 7",
        "+ city 3 | pisa | NULL ; + city 4 | NULL | NULL ; - city 10 | oslo | 7 ; - city 20 | rome | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "MERGE INTO city c USING person p ON c.name = p.city WHEN MATCHED THEN UPDATE SET size = p.age WHEN NOT MATCHED THEN INSERT (id, name) VALUES (p.id, p.city)",
        "",
        "+ city 10 | oslo | 30 ; + city 20 | rome | 41 ; + city 3 | pisa | NULL ; + city 4 | NULL | NULL ; - city 10 | oslo | 7 ; - city 20 | rome | NULL",
    ),
    (
        "MERGE INTO city c USING (VALUES (10), (11)) n(id) ON c.id = n.id WHEN NOT MATCHED THEN INSERT (id, size) VALUES (n.id, DEFAULT) RETURNING *",
        "11 | 11 | NULL | NULL",
        "+ city 11 | NULL | NULL",
    ),
    (
        "MERGE INTO city c USING lives l ON c.id = l.dst AND l.since < 2003 WHEN MATCHED THEN UPDATE SET size = l.since WHEN NOT MATCHED THEN DO NOTHING RETURNING c.id, l.since",
        "10 | 2001 ; 20 | 2002",
        "+ city 10 | oslo | 2001 ; + city 20 | rome | 2002 ; - city 10 | oslo | 7 ; - city 20 | rome | NULL",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city c USING lives l ON c.id = l.dst WHEN MATCHED AND l.since = 2003 THEN DELETE RETURNING c.id",
        "20",
        "- city 20 | rome | NULL ; - lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "MERGE INTO city c USING (VALUES (10), (10)) n(id) ON c.id = n.id WHEN MATCHED THEN DO NOTHING",
        "",
        "",
    ),
    (
        "WITH gone AS (DELETE FROM lives) MERGE INTO city c USING person p ON c.id = p.id WHEN MATCHED THEN DELETE RETURNING *",
        "",
        "- lives 1 | 10 | 2001 ; - lives 1 | 20 | 2002 ; - lives 2 | 20 | 2003 ; - lives 4 | 30 | 2004",
    ),
    (
        "MERGE INTO city c USING person p ON c.name = p.city WHEN MATCHED THEN DO NOTHING",
        "",
        "",
    ),
];

#[test]
fn rows_are_merged_as_in_postgresql() {
    done_as_said(ANSWERS);
}

#[test]
fn a_row_that_is_met_twice_is_changed_by_neither() {
    let mut asked = people();
    let before = kept(&asked);
    for (rest, why) in [
        (
            "lives l ON c.id = l.dst WHEN MATCHED THEN UPDATE SET size = l.since",
            "cannot affect row a second time",
        ),
        (
            "lives l ON c.id = l.dst WHEN MATCHED THEN DELETE \
             WHEN NOT MATCHED BY SOURCE THEN DELETE",
            "cannot affect row a second time",
        ),
        (
            "(VALUES (50), (50)) n(id) ON c.id = n.id WHEN NOT MATCHED THEN INSERT (id) VALUES (n.id)",
            "only one may",
        ),
    ] {
        asked.change_fails(&format!("MERGE INTO city c USING {rest}"), why);
        assert_eq!(kept(&asked), before);
    }
}

#[test]
fn a_row_is_found_by_its_key_and_then_by_its_id() {
    let explained = people().explained(
        "MERGE INTO city c USING person p ON c.id = p.age \
         WHEN MATCHED THEN UPDATE SET size = p.age \
         WHEN NOT MATCHED THEN INSERT (id) VALUES (p.id)",
    );
    let scans: Vec<_> = explained
        .lines()
        .filter_map(|line| line.split_once("->  "))
        .map(|(_, step)| step)
        .filter(|step| step.contains("Scan") && !step.starts_with("CTE"))
        .collect();
    let of_tables = [
        "Id Scan",
        "Seq Scan on person",
        "Index Scan using city_pkey on city",
        "Function Scan on unnest",
        "Function Scan on unnest",
    ];
    assert_eq!(scans, of_tables, "{explained}");
}
