//! What `PostgreSQL` makes of several groupings of the same rows, and of the values of a group in
//! their order.

use super::people;

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT age, city, count(*) FROM person GROUP BY ROLLUP (age, city) ORDER BY age, city, count(*)",
        "25 | NULL | 1 ; 25 | NULL | 1 ; 30 | oslo | 1 ; 30 | NULL | 1 ; 41 | rome | 1 ; 41 | NULL | 1 ; NULL | pisa | 1 ; NULL | NULL | 1 ; NULL | NULL | 4",
    ),
    (
        "SELECT city, count(*), sum(age) FROM person GROUP BY ROLLUP (city) ORDER BY grouping(city), city",
        "oslo | 1 | 30 ; pisa | 1 | NULL ; rome | 1 | 41 ; NULL | 1 | 25 ; NULL | 4 | 96",
    ),
    (
        "SELECT city, grouping(city), count(*) FROM person GROUP BY CUBE (city) ORDER BY 2, 1",
        "oslo | 0 | 1 ; pisa | 0 | 1 ; rome | 0 | 1 ; NULL | 0 | 1 ; NULL | 1 | 4",
    ),
    (
        "SELECT age > 28 AS old, city IS NULL AS away, count(*), min(name) FROM person GROUP BY CUBE (age > 28, city IS NULL) ORDER BY 1, 2, 3",
        "f | t | 1 | dan ; f | NULL | 1 | dan ; t | f | 2 | ann ; t | NULL | 2 | ann ; NULL | f | 1 | cid ; NULL | f | 3 | ann ; NULL | t | 1 | dan ; NULL | NULL | 1 | cid ; NULL | NULL | 4 | ann",
    ),
    (
        "SELECT grouping(age > 28, city IS NULL) AS g, count(*) FROM person GROUP BY CUBE (age > 28, city IS NULL) ORDER BY g, count(*)",
        "0 | 1 ; 0 | 1 ; 0 | 2 ; 1 | 1 ; 1 | 1 ; 1 | 2 ; 2 | 1 ; 2 | 3 ; 3 | 4",
    ),
    (
        "SELECT name, city, count(*) FROM person GROUP BY GROUPING SETS (name, city, ()) ORDER BY 1, 2, 3",
        "ann | NULL | 1 ; bob | NULL | 1 ; cid | NULL | 1 ; dan | NULL | 1 ; NULL | oslo | 1 ; NULL | pisa | 1 ; NULL | rome | 1 ; NULL | NULL | 1 ; NULL | NULL | 4",
    ),
    (
        "SELECT count(*), sum(age), max(name) FROM person GROUP BY ()",
        "4 | 96 | dan",
    ),
    (
        "SELECT count(*), sum(age) FROM person WHERE id > 9 GROUP BY ()",
        "0 | NULL",
    ),
    (
        "SELECT city, count(*) FROM person WHERE id > 9 GROUP BY ROLLUP (city)",
        "NULL | 0",
    ),
    (
        "SELECT city, count(*) FROM person WHERE id > 9 GROUP BY GROUPING SETS ((), (), city)",
        "NULL | 0 ; NULL | 0",
    ),
    (
        "SELECT count(DISTINCT city), count(DISTINCT age), grouping(id > 2) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 3, 1, 2",
        "1 | 1 | 0 ; 2 | 2 | 0 ; 3 | 3 | 1",
    ),
    (
        "SELECT id > 2, string_agg(name, ',' ORDER BY name DESC) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 1",
        "f | bob,ann ; t | dan,cid ; NULL | dan,cid,bob,ann",
    ),
    (
        "SELECT id > 2, array_agg(name ORDER BY id) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 1",
        "f | {ann,bob} ; t | {cid,dan} ; NULL | {ann,bob,cid,dan}",
    ),
    (
        "SELECT id > 2, count(*) FILTER (WHERE age > 26) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 1",
        "f | 2 ; t | 0 ; NULL | 2",
    ),
    (
        "SELECT city, count(*) FROM person GROUP BY ROLLUP (city) HAVING grouping(city) = 1",
        "NULL | 4",
    ),
    (
        "SELECT city, count(*) FROM person GROUP BY ROLLUP (city) HAVING city IS NULL ORDER BY 2",
        "NULL | 1 ; NULL | 4",
    ),
    (
        "SELECT id > 2 AS a, sum(age), rank() OVER (PARTITION BY grouping(id > 2) ORDER BY sum(age) DESC) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 1",
        "f | 71 | 1 ; t | 25 | 2 ; NULL | 96 | 1",
    ),
    (
        "SELECT x, count(*) FROM (SELECT city AS x FROM person GROUP BY ROLLUP (city)) t GROUP BY x ORDER BY x",
        "oslo | 1 ; pisa | 1 ; rome | 1 ; NULL | 2",
    ),
    (
        "SELECT city, (SELECT count(*) FROM city c WHERE c.name = p.city) FROM person p GROUP BY ROLLUP (city) ORDER BY 1, 2",
        "oslo | 1 ; pisa | 0 ; rome | 1 ; NULL | 0 ; NULL | 0",
    ),
    (
        "SELECT p.city, c.size, count(*) FROM person p JOIN city c ON c.name = p.city GROUP BY ROLLUP (p.city, c.size) ORDER BY 1, 2, 3",
        "oslo | 7 | 1 ; oslo | NULL | 1 ; rome | NULL | 1 ; rome | NULL | 1 ; NULL | NULL | 2",
    ),
    (
        "SELECT id > 2, id, count(*) FROM person GROUP BY id > 2, ROLLUP (id) ORDER BY 1, 2",
        "f | 1 | 1 ; f | 2 | 1 ; f | NULL | 2 ; t | 3 | 1 ; t | 4 | 1 ; t | NULL | 2",
    ),
    (
        "SELECT DISTINCT count(*) FROM person GROUP BY CUBE (city, age) ORDER BY 1",
        "1 ; 4",
    ),
    (
        "SELECT city, city, count(*) FROM person GROUP BY ROLLUP (city, city) ORDER BY 1, 3",
        "oslo | oslo | 1 ; oslo | oslo | 1 ; pisa | pisa | 1 ; pisa | pisa | 1 ; rome | rome | 1 ; rome | rome | 1 ; NULL | NULL | 1 ; NULL | NULL | 1 ; NULL | NULL | 4",
    ),
    (
        "SELECT city, count(*) FROM person GROUP BY DISTINCT ROLLUP (city, city) ORDER BY 1, 2",
        "oslo | 1 ; pisa | 1 ; rome | 1 ; NULL | 1 ; NULL | 4",
    ),
    (
        "SELECT upper(city) || '!', count(*) FROM person GROUP BY ROLLUP (city) ORDER BY 1, 2",
        "OSLO! | 1 ; PISA! | 1 ; ROME! | 1 ; NULL | 1 ; NULL | 4",
    ),
    (
        "SELECT coalesce(city, 'all'), count(*) FROM person GROUP BY ROLLUP (city) ORDER BY 1, 2",
        "all | 1 ; all | 4 ; oslo | 1 ; pisa | 1 ; rome | 1",
    ),
    (
        "SELECT CASE WHEN grouping(city) = 1 THEN 'total' ELSE city END AS c, sum(age) FROM person GROUP BY ROLLUP (city) ORDER BY 1, 2",
        "oslo | 30 ; pisa | NULL ; rome | 41 ; total | 96 ; NULL | 25",
    ),
    (
        "SELECT city, count(*) FROM person GROUP BY 1 UNION ALL SELECT city, count(*) FROM person GROUP BY ROLLUP (1) ORDER BY 1, 2",
        "oslo | 1 ; oslo | 1 ; pisa | 1 ; pisa | 1 ; rome | 1 ; rome | 1 ; NULL | 1 ; NULL | 1 ; NULL | 4",
    ),
    (
        "SELECT city, sum(age) FROM person GROUP BY ROLLUP (city) ORDER BY sum(age) DESC NULLS LAST, city LIMIT 2",
        "NULL | 96 ; rome | 41",
    ),
    (
        "SELECT age, count(*) FROM person GROUP BY GROUPING SETS (ROLLUP (age), GROUPING SETS ((), age)) ORDER BY 1, 2",
        "25 | 1 ; 25 | 1 ; 30 | 1 ; 30 | 1 ; 41 | 1 ; 41 | 1 ; NULL | 1 ; NULL | 1 ; NULL | 4 ; NULL | 4",
    ),
    (
        "SELECT g, sum(n) FROM (VALUES (1, 2), (1, 3), (2, 4)) AS v (g, n) GROUP BY ROLLUP (g) ORDER BY g",
        "1 | 5 ; 2 | 4 ; NULL | 9",
    ),
    (
        "SELECT date_trunc('year', d) AS y, count(*) FROM (VALUES (TIMESTAMP '2024-01-02'), (TIMESTAMP '2025-01-02')) AS v (d) GROUP BY ROLLUP (date_trunc('year', d)) ORDER BY y",
        "2024-01-01 00:00:00 | 1 ; 2025-01-01 00:00:00 | 1 ; NULL | 2",
    ),
    (
        "SELECT json_agg(name ORDER BY name) FROM person GROUP BY ROLLUP (id > 2) ORDER BY count(*), min(id)",
        r#"["ann", "bob"] ; ["cid", "dan"] ; ["ann", "bob", "cid", "dan"]"#,
    ),
    (
        "WITH t AS (SELECT city, count(*) AS n FROM person GROUP BY CUBE (city)) SELECT sum(n) FROM t",
        "8",
    ),
    (
        "SELECT city FROM person GROUP BY ROLLUP (city) EXCEPT SELECT city FROM person WHERE id = 1 ORDER BY 1",
        "pisa ; rome ; NULL",
    ),
    (
        "SELECT upper(city), abs(sum(age)), length(city) FROM person GROUP BY CUBE (city) ORDER BY 1, 2",
        "OSLO | 30 | 4 ; PISA | NULL | 4 ; ROME | 41 | 4 ; NULL | 25 | NULL ; NULL | 96 | NULL",
    ),
    (
        "SELECT city, sum(count(*)) OVER (ORDER BY city) FROM person GROUP BY ROLLUP (city) ORDER BY 1, 2",
        "oslo | 1 ; pisa | 2 ; rome | 3 ; NULL | 8 ; NULL | 8",
    ),
    (
        "SELECT city, row_number() OVER (ORDER BY grouping(city), city) FROM person GROUP BY ROLLUP (city) ORDER BY 2",
        "oslo | 1 ; pisa | 2 ; rome | 3 ; NULL | 4 ; NULL | 5",
    ),
    (
        "SELECT p.name, c.name, count(*) FROM person p LEFT JOIN lives l ON l.src = p.id LEFT JOIN city c ON c.id = l.dst GROUP BY GROUPING SETS (p.name, c.name) ORDER BY 1, 2",
        "ann | NULL | 2 ; bob | NULL | 1 ; cid | NULL | 1 ; dan | NULL | 1 ; NULL | bern | 1 ; NULL | oslo | 1 ; NULL | rome | 2 ; NULL | NULL | 1",
    ),
    (
        "SELECT age % 2 AS odd, age % 3 AS third, count(*), grouping(age % 2, age % 3) FROM person GROUP BY ROLLUP (age % 2, age % 3) ORDER BY 4, 1, 2",
        "0 | 0 | 1 | 0 ; 1 | 1 | 1 | 0 ; 1 | 2 | 1 | 0 ; NULL | NULL | 1 | 0 ; 0 | NULL | 1 | 1 ; 1 | NULL | 2 | 1 ; NULL | NULL | 1 | 1 ; NULL | NULL | 4 | 3",
    ),
    (
        "SELECT (SELECT string_agg(coalesce(city, '*') || n, ' ' ORDER BY city, n) FROM (SELECT city, count(*) AS n FROM person GROUP BY ROLLUP (city)) t)",
        "oslo1 pisa1 rome1 *1 *4",
    ),
    (
        "SELECT name FROM person p WHERE EXISTS (SELECT 1 FROM lives l WHERE l.src = p.id GROUP BY ROLLUP (dst) HAVING count(*) = 2) ORDER BY 1",
        "ann",
    ),
    (
        "SELECT city, city = 'oslo', count(*) FROM person GROUP BY ROLLUP (city, city = 'oslo') ORDER BY 1, 2, 3",
        "oslo | t | 1 ; oslo | NULL | 1 ; pisa | f | 1 ; pisa | NULL | 1 ; rome | f | 1 ; rome | NULL | 1 ; NULL | NULL | 1 ; NULL | NULL | 1 ; NULL | NULL | 4",
    ),
    (
        "SELECT count(*) FROM person GROUP BY GROUPING SETS (()) HAVING count(*) > 9",
        "",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age) FROM person",
        "30",
    ),
    (
        "SELECT percentile_cont(0.3) WITHIN GROUP (ORDER BY age DESC) FROM person",
        "34.4",
    ),
    (
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY age) FROM person",
        "30",
    ),
    (
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY age DESC) FROM person",
        "30",
    ),
    (
        "SELECT percentile_disc(0.6) WITHIN GROUP (ORDER BY name) FROM person",
        "cid",
    ),
    ("SELECT mode() WITHIN GROUP (ORDER BY dst) FROM lives", "20"),
    (
        "SELECT mode() WITHIN GROUP (ORDER BY dst DESC) FROM lives",
        "20",
    ),
    (
        "SELECT mode() WITHIN GROUP (ORDER BY city) FROM person",
        "oslo",
    ),
    (
        "SELECT percentile_cont(ARRAY[0.25, 0.5, 0.75]) WITHIN GROUP (ORDER BY age) FROM person",
        "{27.5,30,35.5}",
    ),
    (
        "SELECT percentile_disc(ARRAY[0, 0.5, 1]) WITHIN GROUP (ORDER BY name) FROM person",
        "{ann,bob,dan}",
    ),
    (
        "SELECT (percentile_disc(ARRAY[0, 0.5, 1]) WITHIN GROUP (ORDER BY name))[2] FROM person",
        "bob",
    ),
    (
        "SELECT percentile_cont('{0.25,0.75}'::float8[]) WITHIN GROUP (ORDER BY since) FROM lives",
        "{2001.75,2003.25}",
    ),
    (
        "SELECT id > 2, percentile_cont(0.5) WITHIN GROUP (ORDER BY age), mode() WITHIN GROUP (ORDER BY name) FROM person GROUP BY id > 2 ORDER BY 1",
        "f | 35.5 | ann ; t | 25 | cid",
    ),
    (
        "SELECT id > 2, percentile_cont(0.5) WITHIN GROUP (ORDER BY id) FROM person GROUP BY ROLLUP (id > 2) ORDER BY 1",
        "f | 1.5 ; t | 3.5 ; NULL | 2.5",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age) FILTER (WHERE age > 26) FROM person",
        "35.5",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age) FROM person WHERE id > 9",
        "NULL",
    ),
    (
        "SELECT percentile_cont(NULL) WITHIN GROUP (ORDER BY age) FROM person",
        "NULL",
    ),
    (
        "SELECT percentile_cont(id / 4.0) WITHIN GROUP (ORDER BY age) FROM person GROUP BY id ORDER BY 1",
        "25 ; 30 ; 41 ; NULL",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY d) FROM (VALUES (INTERVAL '1 hour'), (INTERVAL '4 hours')) AS v (d)",
        "02:30:00",
    ),
    (
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY d) FROM (VALUES (DATE '2024-01-02'), (DATE '2024-05-02')) AS v (d)",
        "2024-01-02",
    ),
    (
        "SELECT count(*) FROM person HAVING percentile_cont(0.5) WITHIN GROUP (ORDER BY age) > 29",
        "4",
    ),
    (
        "SELECT city FROM person GROUP BY city ORDER BY percentile_cont(0.5) WITHIN GROUP (ORDER BY age) DESC NULLS LAST, city",
        "rome ; oslo ; NULL ; pisa",
    ),
    (
        "SELECT rank() OVER (ORDER BY mode() WITHIN GROUP (ORDER BY name)), city FROM person GROUP BY city ORDER BY 1",
        "1 | oslo ; 2 | rome ; 3 | pisa ; 4 | NULL",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age + 1) - avg(age) FROM person",
        "-1",
    ),
    (
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY age::float8 / 2) FROM person",
        "15",
    ),
    (
        "SELECT percentile_cont(0.1) WITHIN GROUP (ORDER BY x) FROM generate_series(1, 10) AS x",
        "1.9",
    ),
    (
        "SELECT percentile_disc(0.9) WITHIN GROUP (ORDER BY x), mode() WITHIN GROUP (ORDER BY x % 3) FROM generate_series(1, 10) AS x",
        "9 | 1",
    ),
    (
        "SELECT name, (SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY since) FROM lives l WHERE l.src = p.id) FROM person p ORDER BY 1",
        "ann | 2001 ; bob | 2003 ; cid | NULL ; dan | 2004",
    ),
];

#[test]
fn rows_are_in_groups_of_each_grouping_as_in_postgresql() {
    people().agrees(ANSWERS);
}
