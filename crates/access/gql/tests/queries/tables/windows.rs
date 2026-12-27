//! What is made of each row and of those around it.

use std::collections::BTreeMap;

use crate::graph::asked::Asked;

const PAY: &str = "CREATE TABLE pay (no INTEGER PRIMARY KEY, dept TEXT, who TEXT, sum INTEGER, \
                   made DATE, rate DOUBLE PRECISION)";

const PAYS: &str = "INSERT INTO pay VALUES
    (1, 'a', 'ann', 100, '2026-01-01', 1.5),
    (2, 'a', 'bob', 200, '2026-01-03', 2.5),
    (3, 'a', 'cid', 200, '2026-01-04', NULL),
    (4, 'b', 'dan', 50, '2026-01-02', 0.5),
    (5, 'b', 'eve', NULL, '2026-01-09', 4),
    (6, NULL, 'fay', 300, '2026-02-01', 8),
    (7, 'b', 'gus', 75, NULL, 16)";

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT no, row_number() OVER (ORDER BY no DESC) FROM pay ORDER BY no",
        "1 | 7 ; 2 | 6 ; 3 | 5 ; 4 | 4 ; 5 | 3 ; 6 | 2 ; 7 | 1",
    ),
    (
        "SELECT no, rank() OVER w, dense_rank() OVER w, percent_rank() OVER w, cume_dist() OVER w FROM pay WINDOW w AS (PARTITION BY dept ORDER BY sum) ORDER BY no",
        "1 | 1 | 1 | 0 | 0.3333333333333333 ; 2 | 2 | 2 | 0.5 | 1 ; 3 | 2 | 2 | 0.5 | 1 ; 4 | 1 | 1 | 0 | 0.3333333333333333 ; 5 | 3 | 3 | 1 | 1 ; 6 | 1 | 1 | 0 | 1 ; 7 | 2 | 2 | 0.5 | 0.6666666666666666",
    ),
    (
        "SELECT no, sum(sum) OVER (PARTITION BY dept) FROM pay ORDER BY no",
        "1 | 500 ; 2 | 500 ; 3 | 500 ; 4 | 125 ; 5 | 125 ; 6 | 300 ; 7 | 125",
    ),
    (
        "SELECT no, sum(sum) OVER (PARTITION BY dept ORDER BY no), count(*) OVER (PARTITION BY dept ORDER BY no), avg(rate) OVER (ORDER BY no) FROM pay ORDER BY no",
        "1 | 100 | 1 | 1.5 ; 2 | 300 | 2 | 2 ; 3 | 500 | 3 | 2 ; 4 | 50 | 1 | 1.5 ; 5 | 50 | 2 | 2.125 ; 6 | 300 | 1 | 3.3 ; 7 | 125 | 3 | 5.416666666666667",
    ),
    (
        "SELECT no, count(*) OVER (), max(sum) OVER (), min(who) OVER () FROM pay ORDER BY no LIMIT 2",
        "1 | 7 | 300 | ann ; 2 | 7 | 300 | ann",
    ),
    (
        "SELECT no, lag(sum) OVER (ORDER BY no), lead(sum) OVER (ORDER BY no), lag(sum, 2, 0) OVER (ORDER BY no) FROM pay ORDER BY no",
        "1 | NULL | 200 | 0 ; 2 | 100 | 200 | 0 ; 3 | 200 | 50 | 100 ; 4 | 200 | NULL | 200 ; 5 | 50 | 300 | 200 ; 6 | NULL | 75 | 50 ; 7 | 300 | NULL | NULL",
    ),
    (
        "SELECT no, first_value(who) OVER (PARTITION BY dept ORDER BY sum DESC NULLS LAST, no), last_value(who) OVER (PARTITION BY dept ORDER BY no), nth_value(who, 2) OVER (PARTITION BY dept ORDER BY no) FROM pay ORDER BY no",
        "1 | bob | ann | NULL ; 2 | bob | bob | bob ; 3 | bob | cid | bob ; 4 | gus | dan | NULL ; 5 | gus | eve | eve ; 6 | fay | fay | NULL ; 7 | gus | gus | eve",
    ),
    (
        "SELECT no, ntile(3) OVER (ORDER BY no) FROM pay ORDER BY no",
        "1 | 1 ; 2 | 1 ; 3 | 1 ; 4 | 2 ; 5 | 2 ; 6 | 3 ; 7 | 3",
    ),
    (
        "SELECT no, sum(no) OVER (ORDER BY no ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM pay ORDER BY no",
        "1 | 3 ; 2 | 6 ; 3 | 9 ; 4 | 12 ; 5 | 15 ; 6 | 18 ; 7 | 13",
    ),
    (
        "SELECT no, sum(no) OVER (ORDER BY no ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW) FROM pay ORDER BY no",
        "1 | 2 ; 2 | 4 ; 3 | 6 ; 4 | 8 ; 5 | 10 ; 6 | 12 ; 7 | 6",
    ),
    (
        "SELECT no, sum(sum) OVER (ORDER BY sum RANGE BETWEEN 50 PRECEDING AND 50 FOLLOWING) FROM pay ORDER BY no",
        "1 | 225 ; 2 | 400 ; 3 | 400 ; 4 | 225 ; 5 | NULL ; 6 | 300 ; 7 | 225",
    ),
    (
        "SELECT no, count(*) OVER (ORDER BY made RANGE BETWEEN '2 days' PRECEDING AND CURRENT ROW) FROM pay ORDER BY no",
        "1 | 1 ; 2 | 3 ; 3 | 3 ; 4 | 2 ; 5 | 1 ; 6 | 1 ; 7 | 1",
    ),
    (
        "SELECT no, count(*) OVER (ORDER BY sum GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM pay ORDER BY no",
        "1 | 2 ; 2 | 3 ; 3 | 3 ; 4 | 1 ; 5 | 2 ; 6 | 3 ; 7 | 2",
    ),
    (
        "SELECT no, count(*) OVER (ORDER BY sum GROUPS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE TIES) FROM pay ORDER BY no",
        "1 | 3 ; 2 | 4 ; 3 | 4 ; 4 | 1 ; 5 | 7 ; 6 | 6 ; 7 | 2",
    ),
    (
        "SELECT dept, sum(sum), rank() OVER (ORDER BY sum(sum) DESC), sum(sum(sum)) OVER () FROM pay GROUP BY dept ORDER BY 3",
        "a | 500 | 1 | 925 ; NULL | 300 | 2 | 925 ; b | 125 | 3 | 925",
    ),
    (
        "SELECT dept, count(*), row_number() OVER (ORDER BY count(*) DESC, dept) FROM pay GROUP BY dept HAVING count(*) > 1 ORDER BY 3",
        "a | 3 | 1 ; b | 3 | 2",
    ),
    (
        "SELECT no FROM (SELECT no, row_number() OVER (PARTITION BY dept ORDER BY sum DESC NULLS LAST, no) AS rn FROM pay) t WHERE rn = 1 ORDER BY no",
        "2 ; 6 ; 7",
    ),
    (
        "SELECT DISTINCT dept, count(*) OVER (PARTITION BY dept) FROM pay ORDER BY 1",
        "a | 3 ; b | 3 ; NULL | 1",
    ),
    (
        "SELECT no, sum - avg(sum) OVER (PARTITION BY dept) > 0 FROM pay ORDER BY no",
        "1 | f ; 2 | t ; 3 | t ; 4 | f ; 5 | NULL ; 6 | f ; 7 | t",
    ),
    (
        "SELECT no FROM pay ORDER BY row_number() OVER (ORDER BY who DESC) LIMIT 3",
        "7 ; 6 ; 5",
    ),
    (
        "SELECT no, string_agg(who, '-') OVER (PARTITION BY dept ORDER BY no) FROM pay ORDER BY no",
        "1 | ann ; 2 | ann-bob ; 3 | ann-bob-cid ; 4 | dan ; 5 | dan-eve ; 6 | fay ; 7 | dan-eve-gus",
    ),
    (
        "SELECT no, array_agg(no) OVER (PARTITION BY dept ORDER BY no ROWS 1 PRECEDING) FROM pay ORDER BY no",
        "1 | {1} ; 2 | {1,2} ; 3 | {2,3} ; 4 | {4} ; 5 | {4,5} ; 6 | {6} ; 7 | {5,7}",
    ),
    (
        "SELECT no, count(*) FILTER (WHERE sum > 60) OVER (PARTITION BY dept ORDER BY no) FROM pay ORDER BY no",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 0 ; 5 | 0 ; 6 | 1 ; 7 | 1",
    ),
    (
        "SELECT p.no, q.no, row_number() OVER (PARTITION BY p.no ORDER BY q.no DESC) FROM pay p JOIN pay q ON p.dept = q.dept AND p.no < q.no ORDER BY 1, 2",
        "1 | 2 | 2 ; 1 | 3 | 1 ; 2 | 3 | 1 ; 4 | 5 | 2 ; 4 | 7 | 1 ; 5 | 7 | 1",
    ),
    (
        "WITH r AS (SELECT no, dept, sum(sum) OVER (PARTITION BY dept ORDER BY no) AS s FROM pay) SELECT dept, max(s) FROM r GROUP BY dept ORDER BY dept",
        "a | 500 ; b | 125 ; NULL | 300",
    ),
    (
        "SELECT no, sum(sum) OVER w FROM pay WHERE dept = 'x' WINDOW w AS (ORDER BY no)",
        "",
    ),
    (
        "SELECT no, row_number() OVER (ORDER BY no) + 10 FROM pay WHERE dept = 'a' ORDER BY no",
        "1 | 11 ; 2 | 12 ; 3 | 13",
    ),
    (
        "SELECT no, sum(rate) OVER (ORDER BY no ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING) FROM pay ORDER BY no",
        "1 | 32.5 ; 2 | 31 ; 3 | 28.5 ; 4 | 28.5 ; 5 | 28 ; 6 | 24 ; 7 | 16",
    ),
    (
        "SELECT no, bool_or(sum > 100) OVER (ORDER BY no) FROM pay ORDER BY no",
        "1 | f ; 2 | t ; 3 | t ; 4 | t ; 5 | t ; 6 | t ; 7 | t",
    ),
];

#[test]
fn windows_are_what_postgresql_makes_of_them() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    asked.agrees(ANSWERS);
}

#[test]
fn a_window_of_no_such_size_is_none() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    for (what, why) in [
        ("ntile(0) OVER (ORDER BY no)", "argument of ntile"),
        (
            "nth_value(no, 0) OVER (ORDER BY no)",
            "argument of nth_value",
        ),
        (
            "sum(no) OVER (ORDER BY no ROWS -1 PRECEDING)",
            "size of a frame",
        ),
    ] {
        let text = format!("SELECT {what} FROM pay");
        let error = asked.held().sql(&text, &BTreeMap::new());
        let error = error.err().unwrap_or_else(|| panic!("{text} is done"));
        let told = asked.told(&error);
        assert!(told.contains(why), "{text}: {told}");
    }
}

#[test]
fn lists_that_hold_too_many_rows_together_are_refused() {
    let asked = Asked::default();
    let lists = |count: usize| {
        let text = format!(
            "SELECT count(*) FROM (SELECT array_agg(n) OVER (PARTITION BY n % 2 ORDER BY n) AS a \
             FROM generate_series(1, {count}) AS n) AS t"
        );
        asked.held().sql(&text, &BTreeMap::new())
    };
    assert!(lists(1600).is_ok());
    // The lists of either half are not.
    let error = lists(2200).err().unwrap();
    assert!(asked.told(&error).contains("rows at once"));
}
