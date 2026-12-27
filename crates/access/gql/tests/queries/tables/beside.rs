//! Tables joined by what no index tells of.

use std::collections::BTreeMap;

use super::windows::{PAY, PAYS};
use crate::graph::asked::{Asked, listed};

/// Queries, and what `PostgreSQL` 16 answers to each.
const JOINED: &[(&str, &str)] = &[
    (
        "SELECT p.no, q.no FROM pay p JOIN pay q ON p.sum = q.sum ORDER BY p.no, q.no",
        "1 | 1 ; 2 | 2 ; 2 | 3 ; 3 | 2 ; 3 | 3 ; 4 | 4 ; 6 | 6 ; 7 | 7",
    ),
    (
        "SELECT p.no, q.no FROM pay p JOIN pay q ON p.sum = q.sum AND p.no < q.no ORDER BY p.no",
        "2 | 3",
    ),
    (
        "SELECT p.no, q.no FROM pay p, pay q WHERE p.dept = q.dept AND p.sum = q.sum + 100 AND q.no > 0 ORDER BY p.no, q.no",
        "2 | 1 ; 3 | 1",
    ),
    (
        "SELECT p.no, q.no FROM pay p LEFT JOIN pay q ON p.sum = q.sum AND p.no <> q.no AND q.dept = 'a' ORDER BY p.no",
        "1 | NULL ; 2 | 3 ; 3 | 2 ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, q.no FROM pay p LEFT JOIN pay q ON p.sum = q.sum AND p.dept = 'b' ORDER BY p.no",
        "1 | NULL ; 2 | NULL ; 3 | NULL ; 4 | 4 ; 5 | NULL ; 6 | NULL ; 7 | 7",
    ),
    (
        "SELECT t.no, r.no FROM (SELECT q.no FROM pay p JOIN pay q ON q.no = p.no WHERE p.no > 5) t FULL JOIN pay r ON r.no = t.no ORDER BY t.no, r.no",
        "6 | 6 ; 7 | 7 ; NULL | 1 ; NULL | 2 ; NULL | 3 ; NULL | 4 ; NULL | 5",
    ),
    (
        "SELECT p.no, q.no FROM pay p FULL JOIN pay q ON p.sum = q.no * 50 AND q.no < 4 ORDER BY p.no, q.no",
        "1 | 2 ; 2 | NULL ; 3 | NULL ; 4 | 1 ; 5 | NULL ; 6 | NULL ; 7 | NULL ; NULL | 3 ; NULL | 4 ; NULL | 5 ; NULL | 6 ; NULL | 7",
    ),
    (
        "SELECT p.no, q.no FROM pay p RIGHT JOIN pay q ON p.sum = q.no * 50 ORDER BY q.no, p.no",
        "4 | 1 ; 1 | 2 ; NULL | 3 ; 2 | 4 ; 3 | 4 ; NULL | 5 ; 6 | 6 ; NULL | 7",
    ),
    (
        "SELECT p.no, q.no FROM pay p JOIN pay q ON p.rate = q.no ORDER BY p.no",
        "5 | 4",
    ),
    (
        "SELECT p.no, q.no FROM pay p JOIN pay q ON p.made::timestamp = q.made ORDER BY p.no",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 4 ; 5 | 5 ; 6 | 6",
    ),
    (
        "SELECT p.no, q.no FROM pay p JOIN pay q ON (p.made::text || 'T00:00:00+00')::timestamptz = (q.made::text || 'T05:30:00+05:30')::timestamptz ORDER BY p.no",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 4 ; 5 | 5 ; 6 | 6",
    ),
    (
        "SELECT p.no, t.n FROM pay p JOIN (SELECT dept, count(*) AS n FROM pay GROUP BY dept) t ON t.dept = p.dept ORDER BY p.no",
        "1 | 3 ; 2 | 3 ; 3 | 3 ; 4 | 3 ; 5 | 3 ; 7 | 3",
    ),
    (
        "SELECT p.no, t.n FROM pay p LEFT JOIN (SELECT dept, count(*) AS n FROM pay GROUP BY dept) t ON t.dept = p.dept AND t.n = p.no ORDER BY p.no",
        "1 | NULL ; 2 | NULL ; 3 | 3 ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, t.n FROM pay p, (SELECT count(*) AS n FROM pay) t WHERE p.no < 3 ORDER BY p.no",
        "1 | 7 ; 2 | 7",
    ),
    (
        "SELECT p.no, t.no FROM pay p LEFT JOIN (SELECT no FROM pay WHERE no > 100) t ON true WHERE p.no < 3 ORDER BY p.no",
        "1 | NULL ; 2 | NULL",
    ),
    (
        "SELECT p.no, n FROM pay p JOIN generate_series(1, 200, 25) AS n ON n = p.sum - 24 ORDER BY p.no",
        "1 | 76 ; 2 | 176 ; 3 | 176 ; 4 | 26 ; 7 | 51",
    ),
    (
        "SELECT p.no, v.word FROM pay p JOIN (VALUES (1, 'one'), (2, 'two'), (2, 'deux'), (NULL, 'none')) AS v(no, word) ON v.no = p.no ORDER BY p.no, v.word",
        "1 | one ; 2 | deux ; 2 | two",
    ),
    (
        "SELECT p.no, q.no, r.no FROM pay p JOIN pay q ON q.sum = p.sum JOIN pay r ON r.sum = q.sum AND r.dept = p.dept ORDER BY p.no, q.no, r.no",
        "1 | 1 | 1 ; 2 | 2 | 2 ; 2 | 2 | 3 ; 2 | 3 | 2 ; 2 | 3 | 3 ; 3 | 2 | 2 ; 3 | 2 | 3 ; 3 | 3 | 2 ; 3 | 3 | 3 ; 4 | 4 | 4 ; 7 | 7 | 7",
    ),
    (
        "SELECT p.no, q.no, r.no FROM pay p LEFT JOIN pay q ON q.sum = p.sum * 2 LEFT JOIN pay r ON r.rate = q.no ORDER BY p.no, q.no",
        "1 | 2 | NULL ; 1 | 3 | NULL ; 2 | NULL | NULL ; 3 | NULL | NULL ; 4 | 1 | NULL ; 5 | NULL | NULL ; 6 | NULL | NULL ; 7 | NULL | NULL",
    ),
    (
        "SELECT p.who, q.who, p.no * 10 + q.no, upper(q.who) FROM pay p JOIN pay q ON p.dept = q.dept WHERE q.who > p.who AND q.made IS NOT NULL ORDER BY p.who, q.who",
        "ann | bob | 12 | BOB ; ann | cid | 13 | CID ; bob | cid | 23 | CID ; dan | eve | 45 | EVE",
    ),
    (
        "SELECT p.dept, count(*), sum(q.no) FROM pay p JOIN pay q ON p.dept = q.dept GROUP BY p.dept ORDER BY 1",
        "a | 9 | 18 ; b | 9 | 48",
    ),
    (
        "SELECT DISTINCT q.dept FROM pay p JOIN pay q ON p.dept = q.dept ORDER BY 1",
        "a ; b",
    ),
    (
        "SELECT p.no FROM pay p WHERE EXISTS (SELECT 1 FROM pay q WHERE q.sum = p.sum AND q.no <> p.no) ORDER BY p.no",
        "2 ; 3",
    ),
    (
        "SELECT p.no FROM pay p WHERE p.sum IN (SELECT q.no * 100 FROM pay q) ORDER BY p.no",
        "1 ; 2 ; 3 ; 6",
    ),
    (
        "SELECT p.no, (SELECT max(q.no) FROM pay q WHERE q.dept = p.dept), (SELECT max(no) FROM pay) FROM pay p ORDER BY p.no",
        "1 | 3 | 7 ; 2 | 3 | 7 ; 3 | 3 | 7 ; 4 | 7 | 7 ; 5 | 7 | 7 ; 6 | NULL | 7 ; 7 | 7 | 7",
    ),
    (
        "SELECT p.no, t.no FROM pay p, LATERAL (SELECT q.no FROM pay q JOIN pay r ON q.sum = r.sum WHERE q.dept = p.dept AND q.no <> r.no) t ORDER BY p.no, t.no",
        "1 | 2 ; 1 | 3 ; 2 | 2 ; 2 | 3 ; 3 | 2 ; 3 | 3",
    ),
    (
        "WITH RECURSIVE up AS (SELECT no, sum FROM pay WHERE no = 4 UNION SELECT q.no, q.sum FROM up JOIN pay q ON q.sum = up.sum + 25 OR q.sum = up.sum * 2) SELECT no FROM up ORDER BY no",
        "1 ; 2 ; 3 ; 4 ; 7",
    ),
    (
        "WITH RECURSIVE up AS (SELECT no, sum FROM pay WHERE no = 4 UNION SELECT q.no, q.sum FROM up JOIN pay q ON q.sum = up.sum * 2) SELECT no FROM up ORDER BY no",
        "1 ; 2 ; 3 ; 4",
    ),
    (
        "SELECT p.no FROM pay p JOIN pay q ON p.sum = q.sum AND q.no = p.no ORDER BY p.no LIMIT 3",
        "1 ; 2 ; 3",
    ),
    (
        "SELECT p.no, t.no, t.word FROM pay p LEFT JOIN (SELECT q.no, q.sum, 'x' || q.no AS word FROM pay q JOIN pay r ON r.sum = q.sum WHERE r.no > 1) t ON t.sum = p.sum AND t.no <> 2 ORDER BY p.no, t.no",
        "1 | NULL | NULL ; 2 | 3 | x3 ; 2 | 3 | x3 ; 3 | 3 | x3 ; 3 | 3 | x3 ; 4 | 4 | x4 ; 5 | NULL | NULL ; 6 | 6 | x6 ; 7 | 7 | x7",
    ),
    (
        "SELECT p.no, t.no FROM pay p LEFT JOIN (SELECT no, dept FROM pay) t ON t.dept = p.dept AND p.no > 2 AND p.sum IS NOT NULL ORDER BY p.no, t.no",
        "1 | NULL ; 2 | NULL ; 3 | 1 ; 3 | 2 ; 3 | 3 ; 4 | 4 ; 4 | 5 ; 4 | 7 ; 5 | NULL ; 6 | NULL ; 7 | 4 ; 7 | 5 ; 7 | 7",
    ),
    (
        "SELECT p.no, t.sum FROM pay p LEFT JOIN (SELECT DISTINCT sum FROM pay) t ON t.sum = p.sum ORDER BY p.no",
        "1 | 100 ; 2 | 200 ; 3 | 200 ; 4 | 50 ; 5 | NULL ; 6 | 300 ; 7 | 75",
    ),
    (
        "SELECT p.no, t.sum FROM pay p, LATERAL (SELECT DISTINCT q.dept, q.sum FROM pay q WHERE q.sum = p.sum) t ORDER BY p.no, t.sum",
        "1 | 100 ; 2 | 200 ; 3 | 200 ; 4 | 50 ; 6 | 300 ; 7 | 75",
    ),
    (
        "SELECT p.no, t.no FROM pay p, LATERAL (SELECT q.no FROM pay q WHERE q.dept = p.dept ORDER BY q.no DESC LIMIT 1) t ORDER BY p.no",
        "1 | 3 ; 2 | 3 ; 3 | 3 ; 4 | 7 ; 5 | 7 ; 7 | 7",
    ),
    (
        "SELECT p.no, t.no FROM pay p, LATERAL (SELECT q.no FROM pay q WHERE q.dept = p.dept AND q.sum > p.sum) t ORDER BY p.no, t.no",
        "1 | 2 ; 1 | 3 ; 4 | 7",
    ),
    (
        "SELECT p.no, t.n FROM pay p, LATERAL (SELECT row_number() OVER (ORDER BY q.no) AS n, q.no FROM pay q WHERE q.dept = p.dept) t WHERE t.no = p.no ORDER BY p.no",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 1 ; 5 | 2 ; 7 | 3",
    ),
    (
        "SELECT p.no, t.m FROM pay p LEFT JOIN LATERAL (SELECT q.no + p.no AS m FROM pay q WHERE q.sum = p.sum) t ON true ORDER BY p.no, t.m",
        "1 | 2 ; 2 | 4 ; 2 | 5 ; 3 | 5 ; 3 | 6 ; 4 | 8 ; 5 | NULL ; 6 | 12 ; 7 | 14",
    ),
    (
        "SELECT p.no, t.no, u.no FROM pay p LEFT JOIN (SELECT no, sum FROM pay) t ON t.sum = p.sum LEFT JOIN (SELECT no, rate FROM pay) u ON u.rate = t.no ORDER BY p.no, t.no",
        "1 | 1 | NULL ; 2 | 2 | NULL ; 2 | 3 | NULL ; 3 | 2 | NULL ; 3 | 3 | NULL ; 4 | 4 | 5 ; 5 | NULL | NULL ; 6 | 6 | NULL ; 7 | 7 | NULL",
    ),
    (
        "SELECT p.no, t.x FROM pay p LEFT JOIN (SELECT q.no, x FROM pay q, unnest(ARRAY[q.no, q.no * 10]) AS x) t ON t.x = p.no ORDER BY p.no, t.x",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 4 ; 5 | 5 ; 6 | 6 ; 7 | 7",
    ),
    (
        "SELECT p.no, x FROM pay p JOIN unnest(ARRAY[1, 2, 2, NULL]) AS x ON x = p.no ORDER BY p.no",
        "1 | 1 ; 2 | 2 ; 2 | 2",
    ),
    (
        "SELECT p.no FROM (SELECT no FROM pay WHERE no > 100) p JOIN pay q ON p.no = 1 / (q.no - q.no)",
        "",
    ),
];

/// Queries within others that are told what row is around them, and the answers of
/// `PostgreSQL` 16.
const WITHIN: &[(&str, &str)] = &[
    (
        "SELECT p.no, (SELECT count(*) FROM pay q WHERE q.dept = p.dept), (SELECT sum(q.sum) FROM pay q WHERE q.dept = p.dept AND q.no > 1) FROM pay p ORDER BY p.no",
        "1 | 3 | 400 ; 2 | 3 | 400 ; 3 | 3 | 400 ; 4 | 3 | 125 ; 5 | 3 | 125 ; 6 | 0 | NULL ; 7 | 3 | 125",
    ),
    (
        "SELECT p.no, (SELECT coalesce(max(q.no), -1) FROM pay q WHERE q.sum = p.no * 100) FROM pay p ORDER BY p.no",
        "1 | 1 ; 2 | 3 ; 3 | 6 ; 4 | -1 ; 5 | -1 ; 6 | -1 ; 7 | -1",
    ),
    (
        "SELECT p.no FROM pay p WHERE p.sum = (SELECT max(q.sum) FROM pay q WHERE q.dept = p.dept) ORDER BY p.no",
        "2 ; 3 ; 7",
    ),
    (
        "SELECT p.no FROM pay p WHERE NOT EXISTS (SELECT 1 FROM pay q WHERE q.dept = p.dept AND q.no > 5) ORDER BY p.no",
        "1 ; 2 ; 3 ; 6",
    ),
    (
        "SELECT p.no FROM pay p WHERE p.no NOT IN (SELECT q.sum / 50 FROM pay q WHERE q.dept = p.dept AND q.sum IS NOT NULL) ORDER BY p.no",
        "1 ; 3 ; 4 ; 5 ; 6 ; 7",
    ),
    (
        "SELECT p.no, t.no, t.who FROM pay p, LATERAL (SELECT q.no, q.who FROM pay q WHERE q.dept = p.dept ORDER BY q.sum DESC NULLS LAST, q.no LIMIT 2) t ORDER BY p.no, t.no",
        "1 | 2 | bob ; 1 | 3 | cid ; 2 | 2 | bob ; 2 | 3 | cid ; 3 | 2 | bob ; 3 | 3 | cid ; 4 | 4 | dan ; 4 | 7 | gus ; 5 | 4 | dan ; 5 | 7 | gus ; 7 | 4 | dan ; 7 | 7 | gus",
    ),
    (
        "SELECT p.no, t.n, t.s FROM pay p LEFT JOIN LATERAL (SELECT q.sum AS s, count(*) AS n FROM pay q WHERE q.dept = p.dept GROUP BY q.sum HAVING count(*) > 1) t ON true ORDER BY p.no",
        "1 | 2 | 200 ; 2 | 2 | 200 ; 3 | 2 | 200 ; 4 | NULL | NULL ; 5 | NULL | NULL ; 6 | NULL | NULL ; 7 | NULL | NULL",
    ),
    (
        "SELECT p.no, (SELECT string_agg(q.who, ',' ORDER BY q.who DESC) FROM pay q WHERE q.dept = p.dept AND p.no > 1) FROM pay p ORDER BY p.no",
        "1 | NULL ; 2 | cid,bob,ann ; 3 | cid,bob,ann ; 4 | gus,eve,dan ; 5 | gus,eve,dan ; 6 | NULL ; 7 | gus,eve,dan",
    ),
    (
        "SELECT p.no, (SELECT count(*) FROM pay q JOIN pay r ON r.sum = q.sum WHERE q.dept = p.dept) FROM pay p ORDER BY p.no",
        "1 | 5 ; 2 | 5 ; 3 | 5 ; 4 | 2 ; 5 | 2 ; 6 | 0 ; 7 | 2",
    ),
    (
        "SELECT p.no, (SELECT count(*) + p.no FROM pay q WHERE q.dept = p.dept) FROM pay p ORDER BY p.no",
        "1 | 4 ; 2 | 5 ; 3 | 6 ; 4 | 7 ; 5 | 8 ; 6 | 6 ; 7 | 10",
    ),
    (
        "SELECT p.no, (SELECT count(*) FROM pay q WHERE q.dept = p.dept AND q.sum > p.sum) FROM pay p ORDER BY p.no",
        "1 | 2 ; 2 | 0 ; 3 | 0 ; 4 | 1 ; 5 | 0 ; 6 | 0 ; 7 | 0",
    ),
    (
        "SELECT p.no, (SELECT count(DISTINCT q.sum) FROM pay q WHERE q.dept = p.dept AND q.made < '2026-01-04') FROM pay p ORDER BY p.no",
        "1 | 2 ; 2 | 2 ; 3 | 2 ; 4 | 1 ; 5 | 1 ; 6 | 0 ; 7 | 1",
    ),
    (
        "SELECT p.no, (SELECT max((SELECT count(*) FROM pay r WHERE r.sum = q.sum)) FROM pay q WHERE q.dept = p.dept) FROM pay p ORDER BY p.no",
        "1 | 2 ; 2 | 2 ; 3 | 2 ; 4 | 1 ; 5 | 1 ; 6 | NULL ; 7 | 1",
    ),
    (
        "SELECT p.no, t.no, t.n FROM pay p, LATERAL (SELECT q.no, row_number() OVER (ORDER BY q.sum NULLS FIRST, q.no) AS n FROM pay q WHERE q.dept = p.dept) t WHERE t.n <= 2 ORDER BY p.no, t.n",
        "1 | 1 | 1 ; 1 | 2 | 2 ; 2 | 1 | 1 ; 2 | 2 | 2 ; 3 | 1 | 1 ; 3 | 2 | 2 ; 4 | 5 | 1 ; 4 | 4 | 2 ; 5 | 5 | 1 ; 5 | 4 | 2 ; 7 | 5 | 1 ; 7 | 4 | 2",
    ),
    (
        "SELECT p.no, t.sum FROM pay p, LATERAL (SELECT q.sum FROM pay q WHERE q.dept = p.dept UNION SELECT 1) t ORDER BY p.no, t.sum",
        "1 | 1 ; 1 | 100 ; 1 | 200 ; 2 | 1 ; 2 | 100 ; 2 | 200 ; 3 | 1 ; 3 | 100 ; 3 | 200 ; 4 | 1 ; 4 | 50 ; 4 | 75 ; 4 | NULL ; 5 | 1 ; 5 | 50 ; 5 | 75 ; 5 | NULL ; 6 | 1 ; 7 | 1 ; 7 | 50 ; 7 | 75 ; 7 | NULL",
    ),
    (
        "SELECT p.no, (SELECT q.who FROM pay q WHERE q.sum = p.sum AND q.no > p.no) FROM pay p ORDER BY p.no",
        "1 | NULL ; 2 | cid ; 3 | NULL ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, t.w FROM pay p, LATERAL (SELECT (SELECT r.who FROM pay r WHERE r.no = u.m) AS w FROM (SELECT max(q.no) AS m FROM pay q WHERE q.dept = p.dept) u) t ORDER BY p.no",
        "1 | cid ; 2 | cid ; 3 | cid ; 4 | gus ; 5 | gus ; 6 | NULL ; 7 | gus",
    ),
    (
        "SELECT p.no, t.w FROM pay p, LATERAL (SELECT sum(r.no) AS w FROM (SELECT q.sum FROM pay q WHERE q.dept = p.dept ORDER BY q.no LIMIT 2) u JOIN pay r ON r.sum = u.sum) t ORDER BY p.no",
        "1 | 6 ; 2 | 6 ; 3 | 6 ; 4 | 4 ; 5 | 4 ; 6 | NULL ; 7 | 4",
    ),
    (
        "SELECT p.no, t.no FROM pay p LEFT JOIN LATERAL (SELECT q.no FROM pay q WHERE q.no > p.no AND q.dept = p.dept ORDER BY q.no LIMIT 1) t ON true ORDER BY p.no",
        "1 | 2 ; 2 | 3 ; 3 | NULL ; 4 | 5 ; 5 | 7 ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, (SELECT count(*) FROM pay q WHERE q.no = p.no - 1 AND q.sum < 200) FROM pay p ORDER BY p.no",
        "1 | 0 ; 2 | 1 ; 3 | 0 ; 4 | 0 ; 5 | 1 ; 6 | 0 ; 7 | 0",
    ),
    (
        "SELECT p.no, (SELECT max(x) FROM unnest(ARRAY[p.no, p.sum]) AS x) FROM pay p ORDER BY p.no",
        "1 | 100 ; 2 | 200 ; 3 | 200 ; 4 | 50 ; 5 | 5 ; 6 | 300 ; 7 | 75",
    ),
    (
        "SELECT p.no, (SELECT count(*) FROM pay r WHERE r.dept = q.dept) FROM pay p LEFT JOIN pay q ON q.no = p.no + 3 ORDER BY p.no",
        "1 | 3 ; 2 | 3 ; 3 | 0 ; 4 | 3 ; 5 | 0 ; 6 | 0 ; 7 | 0",
    ),
    (
        "SELECT p.no, (SELECT max(r.sum) FROM pay r WHERE r.sum < q.sum) FROM pay p LEFT JOIN pay q ON q.no = p.no + 3 ORDER BY p.no",
        "1 | NULL ; 2 | NULL ; 3 | 200 ; 4 | 50 ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, r.no FROM pay p LEFT JOIN pay q ON q.no = p.no + 3 JOIN pay r ON r.sum = q.sum * 2 ORDER BY p.no, r.no",
        "1 | 1",
    ),
    (
        "SELECT p.no, r.no FROM pay p LEFT JOIN pay q ON q.no = p.no + 3 LEFT JOIN pay r ON r.sum = q.sum * 2 AND r.no > p.no ORDER BY p.no, r.no",
        "1 | NULL ; 2 | NULL ; 3 | NULL ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, t.n FROM pay p LEFT JOIN pay q ON q.no = p.no + 3 CROSS JOIN LATERAL (SELECT count(*) AS n FROM pay r WHERE r.no > q.no) t ORDER BY p.no",
        "1 | 3 ; 2 | 2 ; 3 | 1 ; 4 | 0 ; 5 | 0 ; 6 | 0 ; 7 | 0",
    ),
];

#[test]
fn rows_are_joined_by_what_is_equal() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    asked.agrees(JOINED);
    asked.agrees(WITHIN);
}

#[test]
fn as_many_are_joined_as_there_are_and_not_as_there_are_pairs() {
    let asked = Asked::default();
    let numbers = "(SELECT n, n % 7 AS m FROM generate_series(1, 3000) AS n)";
    for (joins, count) in [
        ("JOIN {} b ON a.n = b.n", "3000"),
        ("JOIN {} b ON a.n = b.n * 2 AND b.m = 0", "214"),
        ("JOIN generate_series(1, 3000) AS s ON s = a.n", "3000"),
        ("JOIN {} b ON a.n = b.n::text::numeric", "3000"),
        ("LEFT JOIN {} b ON a.n = b.n * 2 AND a.m > 0", "3000"),
        ("JOIN {} b ON a.n = b.n JOIN {} c ON c.n = b.n + 1", "2999"),
    ] {
        let joins = joins.replace("{}", numbers);
        let text = format!("SELECT count(*) FROM {numbers} a {joins}");
        for answer in asked.held().sql(&text, &BTreeMap::new()).expect(&text) {
            assert_eq!(listed(answer.rows()), [count], "{text}");
        }
    }
}

#[test]
fn a_query_within_is_asked_for_as_many_rows_as_can_be() {
    let asked = Asked::default();
    // More than a query may have at once, for all of them together.
    let text = "SELECT sum(t.c) FROM generate_series(1, 1100) AS n, \
                LATERAL (SELECT count(*) AS c FROM generate_series(1, 1000) AS m WHERE m <= n) t";
    for answer in asked.held().sql(text, &BTreeMap::new()).expect(text) {
        assert_eq!(listed(answer.rows()), ["600500"]);
    }
}
