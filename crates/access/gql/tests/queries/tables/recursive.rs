//! `WITH RECURSIVE`: rows made of the rows before them.

use super::{found, towns};

/// Statements that read the rows they gave, and what they find.
const ANSWERS: &[(&str, &str)] = &[
    (
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) \
         SELECT n FROM t",
        "1; 2; 3; 4; 5",
    ),
    // What the first finds none of is made nothing of.
    (
        "WITH RECURSIVE t(n) AS (SELECT age FROM person WHERE age > 90 UNION ALL \
         SELECT n + 1 FROM t) SELECT count(*) FROM t",
        "0",
    ),
    // A row that was there before is made nothing of again, so that a circle
    // ends.
    (
        "WITH RECURSIVE t(n) AS (SELECT 0 UNION SELECT (n + 2) % 6 FROM t) \
         SELECT n FROM t ORDER BY n",
        "0; 2; 4",
    ),
    // Nor is one that the same rows give twice.
    (
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION SELECT m FROM t, \
         (VALUES (1), (2), (2)) AS v(m)) SELECT n FROM t ORDER BY n",
        "1; 2",
    ),
    // Where all rows are kept, there are as many as ways to them.
    (
        "WITH RECURSIVE t(n, m) AS (SELECT 1, 1 UNION ALL \
         SELECT n + 1, v.m FROM t, (VALUES (1), (1)) AS v(m) WHERE n < 4) \
         SELECT n, count(*) FROM t GROUP BY n ORDER BY n",
        "1, 1; 2, 2; 3, 4; 4, 8",
    ),
    // Those whom one knows, and those whom they know.
    (
        "WITH RECURSIVE known(id, name, far) AS ( \
         SELECT p._id, p.name, 0 FROM person p WHERE p.name = 'Ada' \
         UNION ALL SELECT q._id, q.name, known.far + 1 FROM known \
         JOIN knows k ON k._src = known.id JOIN person q ON q._id = k._dst) \
         SELECT name, far FROM known ORDER BY far, name",
        "Ada, 0; Bob, 1; Cyd, 1; Cyd, 2",
    ),
    // The other table is written first.
    (
        "WITH RECURSIVE t(n) AS (SELECT 25 UNION ALL \
         SELECT p.age FROM person p JOIN t ON p.age = t.n + 6) SELECT n FROM t",
        "25; 31",
    ),
    // Whichever is named first.
    (
        "WITH RECURSIVE b(id, n) AS (SELECT 1, 0 UNION ALL SELECT t.up, b.n + 1 \
         FROM (VALUES (1, 2), (2, 3), (3, 0)) AS t(id, up) JOIN b ON b.id = t.id) \
         SELECT id, n FROM b ORDER BY n",
        "1, 0; 2, 1; 3, 2; 0, 3",
    ),
    (
        "WITH RECURSIVE t(n) AS (SELECT 25 UNION ALL \
         SELECT p.age FROM person p, t WHERE p.age = t.n + 6 AND p.name < 'B') SELECT n FROM t",
        "25; 31",
    ),
    // Beside rows that are drawn, which stay in their order, too.
    (
        "WITH RECURSIVE t(n) AS (SELECT 25 UNION ALL \
         SELECT p.age FROM (SELECT age, random() AS r FROM person) AS p, \
         (SELECT n + 6 AS n FROM t) AS b WHERE p.age = b.n AND p.r < 2) SELECT n FROM t",
        "25; 31",
    ),
    // One for each row that it is asked for.
    (
        "SELECT name, (WITH RECURSIVE t(n) AS (SELECT age UNION ALL \
         SELECT n - 10 FROM t WHERE n > 10) SELECT min(n) FROM t) FROM person ORDER BY name",
        "Ada, 1; Bob, 5; Cyd, -",
    ),
    // Read twice, it is made twice.
    (
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3) \
         SELECT a.n, b.n FROM t a JOIN t b ON a.n = b.n + 1 ORDER BY 1",
        "2, 1; 3, 2",
    ),
    (
        "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + $1 FROM t WHERE n < 50) \
         SELECT max(n) FROM t",
        "51",
    ),
];

#[test]
fn rows_are_made_of_the_rows_before_them_until_none_come() {
    let held = towns();
    let wrong = ANSWERS.iter().filter_map(|(text, rows)| {
        let told = found(&held, text);
        (told != *rows).then(|| format!("{text}\n  {told}\n  {rows}"))
    });
    assert_eq!(wrong.collect::<Vec<_>>().join("\n"), "");
}

#[test]
fn what_never_ends_is_refused_once_it_is_too_much() {
    let text = "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT m FROM t, \
                generate_series(1, 64) AS s(m)) SELECT count(*) FROM t";
    let told = found(&towns(), text);
    let is_too_much = ["rows", "memory"].iter().any(|what| told.contains(what));
    assert!(is_too_much, "{told}");
}
