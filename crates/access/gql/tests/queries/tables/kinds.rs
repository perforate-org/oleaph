//! What a value is said to be by what computes it: what a cast, an operator and a quoted literal
//! mean goes by that.

use super::windows::{PAY, PAYS};
use crate::graph::asked::Asked;

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT sum((p.sum > 150)::int), sum((p.dept = 'a' AND p.sum > 100)::int) FROM pay p",
        "3 | 2",
    ),
    (
        "SELECT p.no, (p.dept ~ 'b')::int + (p.sum IN (200, 300))::int FROM pay p ORDER BY 1",
        "1 | 0 ; 2 | 1 ; 3 | 1 ; 4 | 1 ; 5 | NULL ; 6 | NULL ; 7 | 1",
    ),
    (
        "SELECT p.no, p.made + p.no * INTERVAL '3 hours', p.made - INTERVAL '1 day' / 2 FROM pay p ORDER BY 1",
        "1 | 2026-01-01 03:00:00 | 2025-12-31 12:00:00 ; 2 | 2026-01-03 06:00:00 | 2026-01-02 12:00:00 ; 3 | 2026-01-04 09:00:00 | 2026-01-03 12:00:00 ; 4 | 2026-01-02 12:00:00 | 2026-01-01 12:00:00 ; 5 | 2026-01-09 15:00:00 | 2026-01-08 12:00:00 ; 6 | 2026-02-01 18:00:00 | 2026-01-31 12:00:00 ; 7 | NULL | NULL",
    ),
    (
        "SELECT p.no, p.made + (TIMESTAMP '2026-01-02 03:00' - p.made) FROM pay p ORDER BY 1",
        "1 | 2026-01-02 03:00:00 ; 2 | 2026-01-02 03:00:00 ; 3 | 2026-01-02 03:00:00 ; 4 | 2026-01-02 03:00:00 ; 5 | 2026-01-02 03:00:00 ; 6 | 2026-01-02 03:00:00 ; 7 | NULL",
    ),
    (
        "SELECT p.no, p.made + CASE WHEN p.no < 3 THEN NULL ELSE INTERVAL '90 minutes' END FROM pay p ORDER BY 1",
        "1 | NULL ; 2 | NULL ; 3 | 2026-01-04 01:30:00 ; 4 | 2026-01-02 01:30:00 ; 5 | 2026-01-09 01:30:00 ; 6 | 2026-02-01 01:30:00 ; 7 | NULL",
    ),
    (
        "SELECT nullif(p.made, DATE '2026-01-05') + 1, p.made + abs(-p.no), p.made + p.no % 3 FROM pay p ORDER BY p.no",
        "2026-01-02 | 2026-01-02 | 2026-01-02 ; 2026-01-04 | 2026-01-05 | 2026-01-05 ; 2026-01-05 | 2026-01-07 | 2026-01-04 ; 2026-01-03 | 2026-01-06 | 2026-01-03 ; 2026-01-10 | 2026-01-14 | 2026-01-11 ; 2026-02-02 | 2026-02-07 | 2026-02-01 ; NULL | NULL | NULL",
    ),
    (
        "SELECT (SELECT max(q.made) FROM pay q) + 30, (SELECT max(q.made) FROM pay q) - p.made FROM pay p ORDER BY p.no",
        "2026-03-03 | 31 ; 2026-03-03 | 29 ; 2026-03-03 | 28 ; 2026-03-03 | 30 ; 2026-03-03 | 23 ; 2026-03-03 | 0 ; 2026-03-03 | NULL",
    ),
    (
        "SELECT p.no FROM pay p WHERE p.made > (SELECT min(q.made) FROM pay q) + 1 ORDER BY 1",
        "2 ; 3 ; 5 ; 6",
    ),
    (
        "SELECT p.no FROM pay p WHERE (SELECT max(q.made) FROM pay q WHERE q.dept = p.dept) > '2026-01-05' ORDER BY 1",
        "4 ; 5 ; 7",
    ),
    (
        "SELECT p.dept, count(*) FROM pay p GROUP BY p.dept HAVING count(*) > '1' AND sum(p.sum) < '900' ORDER BY 1",
        "a | 3 ; b | 3",
    ),
    (
        "SELECT p.no FROM pay p WHERE p.no + 1 = '3' OR p.no % 4 = '3' OR length(p.who) = '9' ORDER BY 1",
        "2 ; 3 ; 7",
    ),
    (
        "SELECT p.no FROM pay p WHERE date_trunc('month', p.made::timestamp) = '2026-01-01' ORDER BY 1",
        "1 ; 2 ; 3 ; 4 ; 5",
    ),
    (
        "SELECT p.no, (((SELECT min(q.no) FROM pay q) + p.no) * 2) FROM pay p WHERE p.no < 4 ORDER BY 1",
        "1 | 4 ; 2 | 6 ; 3 | 8",
    ),
    (
        "SELECT TIMESTAMP '2026-01-02 03:00' + '1 day', TIMESTAMP '2026-01-02 03:00' - '2026-01-01', INTERVAL '1 day' + '2 hours'",
        "2026-01-03 03:00:00 | 1 day 03:00:00 | 1 day 02:00:00",
    ),
    (
        "SELECT count(*) + (SELECT 1), sum((SELECT count(*) FROM pay q WHERE q.dept = p.dept)) FROM pay p",
        "8 | 18",
    ),
    (
        "SELECT p.dept, p.sum + 1, count(*) FROM pay p GROUP BY GROUPING SETS ((p.dept, (p.sum + 1)), ((p.sum + 1))) HAVING p.sum + 1 < 150 ORDER BY 1, 2",
        "a | 101 | 1 ; b | 51 | 1 ; b | 76 | 1 ; NULL | 51 | 1 ; NULL | 76 | 1 ; NULL | 101 | 1",
    ),
];

#[test]
fn a_value_is_of_the_type_that_it_is_of_in_postgresql() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    asked.agrees(ANSWERS);
}
