//! Rows as values, the forms of the standard that take a value out of JSON, patterns of an array,
//! numbers in more shapes and hashes.

use std::collections::BTreeMap;

use super::windows::{PAY, PAYS};
use crate::graph::asked::Asked;

/// Queries, and what `PostgreSQL` 18 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT row(1, row(2, 'a b')), row(NULL), row()",
        r#"(1,"(2,""a b"")") | () | ()"#,
    ),
    (
        "SELECT p IS NULL, p IS NOT NULL, no FROM pay p ORDER BY no",
        "f | t | 1 ; f | t | 2 ; f | f | 3 ; f | t | 4 ; f | f | 5 ; f | f | 6 ; f | f | 7",
    ),
    ("SELECT count(*) FROM pay p WHERE p IS NULL", "0"),
    (
        "SELECT row(1, NULL) IS NULL, row(1, NULL) IS NOT NULL, row(NULL, NULL) IS NULL",
        "f | f | t",
    ),
    (
        "SELECT p = q FROM pay p JOIN pay q USING (no) ORDER BY p.no LIMIT 1",
        "t",
    ),
    (
        "SELECT q FROM pay p LEFT JOIN pay q ON q.no = p.no + 6 ORDER BY p.no LIMIT 2",
        "(7,b,gus,75,,16) ; NULL",
    ),
    (
        "SELECT p::text FROM pay p ORDER BY no LIMIT 1",
        "(1,a,ann,100,2026-01-01,1.5)",
    ),
    (
        "SELECT x.p FROM (SELECT p FROM pay p WHERE no = 1) x",
        "(1,a,ann,100,2026-01-01,1.5)",
    ),
    (
        "SELECT pay FROM pay WHERE no = 1",
        "(1,a,ann,100,2026-01-01,1.5)",
    ),
    (
        "SELECT DISTINCT p FROM pay p WHERE no < 3 ORDER BY p",
        "(1,a,ann,100,2026-01-01,1.5) ; (2,a,bob,200,2026-01-03,2.5)",
    ),
    (
        "SELECT array_agg(p) FROM pay p WHERE no < 3",
        r#"{"(1,a,ann,100,2026-01-01,1.5)","(2,a,bob,200,2026-01-03,2.5)"}"#,
    ),
    ("SELECT (pay).no + 1 FROM pay WHERE no = 1", "2"),
    (
        "SELECT (p).* FROM pay p WHERE no = 1",
        "1 | a | ann | 100 | 2026-01-01 | 1.5",
    ),
    (
        "SELECT coalesce(p, q) FROM pay p JOIN pay q USING (no) WHERE no = 1",
        "(1,a,ann,100,2026-01-01,1.5)",
    ),
    (
        "SELECT max(p.no), p FROM pay p WHERE no = 1 GROUP BY p",
        "1 | (1,a,ann,100,2026-01-01,1.5)",
    ),
    ("SELECT s FROM (SELECT 1 AS a, 'x' AS b) s", "(1,x)"),
    (
        "SELECT s FROM (SELECT 1 AS a, 'x' AS b) s WHERE s IS NOT NULL",
        "(1,x)",
    ),
    ("SELECT s FROM generate_series(1, 2) s", "1 ; 2"),
    ("SELECT row(p.no, p.who) FROM pay p WHERE no = 1", "(1,ann)"),
    ("SELECT length(p::text) FROM pay p WHERE no = 1", "28"),
    (
        "SELECT row(1, 2) = row(1, 2), (1, 'a') = row(1, 'a')",
        "t | t",
    ),
    ("SELECT row(1.5::float8, 'a'::text)::text", "(1.5,a)"),
    ("SELECT ((p)).who FROM pay p WHERE no = 1", "ann"),
    (
        "SELECT p IS DISTINCT FROM q FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 ORDER BY p.no",
        "t ; t ; t ; t ; t ; t ; t",
    ),
    (
        "SELECT p <> q, p = q FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 ORDER BY p.no",
        "t | f ; t | f ; NULL | NULL ; NULL | NULL ; NULL | NULL ; NULL | NULL ; NULL | NULL",
    ),
    (
        "SELECT p = p FROM pay p ORDER BY no",
        "t ; t ; t ; t ; t ; t ; t",
    ),
    (
        "SELECT no FROM pay p ORDER BY p DESC",
        "7 ; 6 ; 5 ; 4 ; 3 ; 2 ; 1",
    ),
    (
        "SELECT p.no, q.no FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 ORDER BY q, p",
        "1 | 6 ; 2 | 7 ; 3 | NULL ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, q.no FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 WHERE q IS NULL ORDER BY p.no",
        "3 | NULL ; 4 | NULL ; 5 | NULL ; 6 | NULL ; 7 | NULL",
    ),
    (
        "SELECT p.no, q.no FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 WHERE NOT (q IS NULL) ORDER BY p.no",
        "1 | 6 ; 2 | 7",
    ),
    (
        "SELECT q.no, count(p) FROM pay p RIGHT JOIN pay q ON q.no = p.no + 5 GROUP BY q.no ORDER BY q.no",
        "1 | 0 ; 2 | 0 ; 3 | 0 ; 4 | 0 ; 5 | 0 ; 6 | 1 ; 7 | 1",
    ),
    (
        "SELECT (p).no, (p).who FROM pay p WHERE (p).no < 3 ORDER BY (p).no",
        "1 | ann ; 2 | bob",
    ),
    (
        "SELECT p FROM pay p ORDER BY p LIMIT 2",
        "(1,a,ann,100,2026-01-01,1.5) ; (2,a,bob,200,2026-01-03,2.5)",
    ),
    (
        "SELECT 1::bool, 0::bool, (2-2)::bool, 5::boolean, NULL::bool, no::bool FROM pay WHERE no = 1",
        "t | f | f | t | NULL | t",
    ),
    (
        r"SELECT U&'caf\00e9', U&'\+01F600x', unistr('\0061\u0062\\'), U&'a\\b'",
        r"café | 😀x | ab\ | a\b",
    ),
    (
        "SELECT concat(p, '!') FROM pay p WHERE no = 1",
        "(1,a,ann,100,2026-01-01,1.5)!",
    ),
    (
        "SELECT string_agg(p::text, ';' ORDER BY no) FROM pay p WHERE no < 3",
        "(1,a,ann,100,2026-01-01,1.5);(2,a,bob,200,2026-01-03,2.5)",
    ),
    (
        "SELECT p.no FROM pay p WHERE p = (SELECT q FROM pay q WHERE q.no = 2)",
        "2",
    ),
    (
        "SELECT p.no FROM pay p WHERE p IN (SELECT q FROM pay q WHERE q.no < 3) ORDER BY 1",
        "1 ; 2",
    ),
    ("SELECT count(*) FROM (SELECT DISTINCT p FROM pay p) x", "7"),
    (
        "SELECT CASE WHEN no = 1 THEN p END FROM pay p WHERE no < 3 ORDER BY no",
        "(1,a,ann,100,2026-01-01,1.5) ; NULL",
    ),
    (
        r#"SELECT row('{}'::int[], '{"a b"}'::text[], '1 day 02:00'::interval, 't'::bool, '\x01'::bytea)"#,
        r#"({},"{""a b""}","1 day 02:00:00",t,"\\x01")"#,
    ),
    (
        "SELECT (SELECT p FROM pay p WHERE no = 3)",
        "(3,a,cid,200,2026-01-04,)",
    ),
    (
        "SELECT row_number() OVER (ORDER BY p DESC), no FROM pay p ORDER BY 1",
        "1 | 7 ; 2 | 6 ; 3 | 5 ; 4 | 4 ; 5 | 3 ; 6 | 2 ; 7 | 1",
    ),
    ("SELECT max((SELECT p.no)) FROM pay p", "7"),
    (
        "SELECT row(p, 1) FROM pay p WHERE no = 1",
        r#"("(1,a,ann,100,2026-01-01,1.5)",1)"#,
    ),
    ("SELECT p.* IS NULL FROM pay p WHERE no = 1", "f"),
    (
        "WITH c AS (SELECT * FROM pay WHERE no < 3) SELECT c FROM c ORDER BY no",
        "(1,a,ann,100,2026-01-01,1.5) ; (2,a,bob,200,2026-01-03,2.5)",
    ),
    (
        "SELECT x FROM (VALUES (1, 'a'), (2, NULL)) x (n, t) ORDER BY n",
        "(1,a) ; (2,)",
    ),
    (
        "SELECT lag(p) OVER (ORDER BY no) FROM pay p WHERE no < 3 ORDER BY no",
        "NULL ; (1,a,ann,100,2026-01-01,1.5)",
    ),
    (
        "SELECT p.no FROM pay p JOIN pay q ON p = q ORDER BY 1",
        "1 ; 2 ; 3 ; 4 ; 5 ; 6 ; 7",
    ),
    ("SELECT (p, 1) IS NOT NULL FROM pay p WHERE no = 1", "t"),
    (
        "SELECT who AS p FROM pay p WHERE no < 3 ORDER BY no",
        "ann ; bob",
    ),
    (
        "SELECT max(p.no) AS p FROM pay p GROUP BY p.dept ORDER BY p.dept",
        "3 ; 7 ; 6",
    ),
    (
        "SELECT array_agg(p.no ORDER BY p DESC) FROM pay p",
        "{7,6,5,4,3,2,1}",
    ),
    (
        "SELECT array_agg(p ORDER BY (p.dept, p.no) DESC) FROM pay p WHERE no < 4",
        r#"{"(3,a,cid,200,2026-01-04,)","(2,a,bob,200,2026-01-03,2.5)","(1,a,ann,100,2026-01-01,1.5)"}"#,
    ),
    (
        "SELECT row_number() OVER (ORDER BY (dept, no) DESC), no FROM pay p ORDER BY 1",
        "1 | 6 ; 2 | 7 ; 3 | 5 ; 4 | 4 ; 5 | 3 ; 6 | 2 ; 7 | 1",
    ),
    (
        "SELECT p.no FROM pay p ORDER BY (p.dept, p.no) DESC LIMIT 3",
        "6 ; 7 ; 5",
    ),
    (
        "SELECT DISTINCT who AS p FROM pay p ORDER BY p",
        "ann ; bob ; cid ; dan ; eve ; fay ; gus",
    ),
    (
        "SELECT DISTINCT ON (dept) p FROM pay p ORDER BY dept, no DESC",
        "(3,a,cid,200,2026-01-04,) ; (7,b,gus,75,,16) ; (6,,fay,300,2026-02-01,8)",
    ),
    (
        "SELECT p.* IS NULL, q.* IS NOT NULL FROM pay p LEFT JOIN pay q ON q.no = p.no + 5 ORDER BY p.no",
        "f | f ; f | f ; f | f ; f | f ; f | f ; f | f ; f | f",
    ),
    (
        "SELECT x.p FROM (SELECT who AS p, no FROM pay p) x ORDER BY x.no",
        "ann ; bob ; cid ; dan ; eve ; fay ; gus",
    ),
    (
        "SELECT (SELECT p.who AS p FROM pay p ORDER BY p.no LIMIT 1)",
        "ann",
    ),
    (
        "SELECT p.no AS p, sum(p.sum) OVER (ORDER BY p.no) FROM pay p ORDER BY p.no",
        "1 | 100 ; 2 | 300 ; 3 | 500 ; 4 | 550 ; 5 | 550 ; 6 | 850 ; 7 | 925",
    ),
    (
        "SELECT p FROM pay p ORDER BY p.no LIMIT 2",
        "(1,a,ann,100,2026-01-01,1.5) ; (2,a,bob,200,2026-01-03,2.5)",
    ),
    (
        "SELECT (p).who FROM pay p ORDER BY p.no LIMIT 2",
        "ann ; bob",
    ),
    ("SELECT count(p) FROM pay p", "7"),
    ("SELECT row(1, 'a', NULL)", "(1,a,)"),
    ("SELECT (1, 2) = (1, 2), row(1,2) < row(1,3)", "t | t"),
    (
        "SELECT p.* FROM pay p WHERE p IS NOT NULL ORDER BY no LIMIT 1",
        "1 | a | ann | 100 | 2026-01-01 | 1.5",
    ),
    (
        "SELECT count(*) FILTER (WHERE q IS NULL) FROM pay p LEFT JOIN pay q ON q.no = p.no + 1",
        "1",
    ),
    (r"SELECT U&'d\0061t'", "dat"),
    (r"SELECT unistr('d\0061t')", "dat"),
    ("SELECT hashtext('a') IS NOT NULL", "t"),
    (
        "SELECT max(sum) - min(sum) AS spread, dept FROM pay GROUP BY dept HAVING count(*) > 1 ORDER BY spread DESC",
        "100 | a ; 25 | b",
    ),
    (
        "SELECT x.a, x.b FROM (SELECT no, no * 2 FROM pay) AS x(a, b) ORDER BY 1 LIMIT 2",
        "1 | 2 ; 2 | 4",
    ),
    (
        "SELECT * FROM (SELECT p.no, q.no FROM pay p JOIN pay q USING (no)) x ORDER BY 1 LIMIT 1",
        "1 | 1",
    ),
    (
        "SELECT s.no FROM (SELECT * FROM pay) s ORDER BY s.no DESC LIMIT 1",
        "7",
    ),
    (
        "WITH a AS (SELECT no FROM pay), b AS (SELECT no + 1 AS no FROM a) SELECT count(*) FROM a JOIN b USING (no)",
        "6",
    ),
    (
        "WITH a AS MATERIALIZED (SELECT random() r) SELECT count(DISTINCT a.r) FROM a, a b WHERE a.r = b.r",
        "1",
    ),
    (
        "SELECT to_char(sum, '999,990.00') FROM pay ORDER BY no LIMIT 2",
        "     100.00 ;      200.00",
    ),
    (
        "SELECT coalesce(dept, 'none') d, count(*) FROM pay GROUP BY 1 ORDER BY 1",
        "a | 3 ; b | 3 ; none | 1",
    ),
    (
        "SELECT coalesce(dept, 'none') d, count(*) FROM pay GROUP BY d ORDER BY d",
        "a | 3 ; b | 3 ; none | 1",
    ),
    (
        "SELECT DISTINCT ON (dept) dept, who FROM pay ORDER BY dept, sum DESC NULLS LAST, no",
        "a | bob ; b | gus ; NULL | fay",
    ),
    (
        "SELECT no FROM pay WHERE who ILIKE '%A%' ORDER BY no",
        "1 ; 4 ; 6",
    ),
    (
        "SELECT no FROM pay WHERE (dept, no) IN (('a', 1), ('b', 4)) ORDER BY no",
        "1 ; 4",
    ),
    (
        "SELECT no FROM pay WHERE no = ANY ('{1,2}'::int[]) ORDER BY no",
        "1 ; 2",
    ),
    (
        "SELECT no FROM pay WHERE no NOT IN (SELECT no FROM pay WHERE no > 2) ORDER BY no",
        "1 ; 2",
    ),
    (
        "SELECT date_trunc('month', made) m, sum(sum) OVER (ORDER BY made) FROM pay ORDER BY made, no LIMIT 2",
        "2026-01-01 00:00:00+00 | 100 ; 2026-01-01 00:00:00+00 | 150",
    ),
    (
        "SELECT generate_series(1, 3), generate_series(1, 2)",
        "1 | 1 ; 2 | 2 ; 3 | NULL",
    ),
    (
        "SELECT no, generate_series(1, 2) FROM pay ORDER BY 1, 2 LIMIT 3",
        "1 | 1 ; 1 | 2 ; 2 | 1",
    ),
    (
        "SELECT d::date FROM generate_series('2026-01-01'::date, '2026-01-03', '1 day') d",
        "2026-01-01 ; 2026-01-02 ; 2026-01-03",
    ),
    (
        "SELECT d::date, count(p.no) FROM generate_series('2026-01-01'::date, '2026-01-03', '1 day') d LEFT JOIN pay p ON p.made = d GROUP BY 1 ORDER BY 1",
        "2026-01-01 | 1 ; 2026-01-02 | 1 ; 2026-01-03 | 1",
    ),
    (
        "SELECT string_agg(who, ', ' ORDER BY who DESC) FROM pay",
        "gus, fay, eve, dan, cid, bob, ann",
    ),
    (
        "SELECT array_agg(DISTINCT dept ORDER BY dept) FROM pay",
        "{a,b,NULL}",
    ),
    (
        "SELECT array(SELECT who FROM pay ORDER BY no LIMIT 2)",
        "{ann,bob}",
    ),
    (
        "SELECT unnest(array[1,2]), unnest(array['a','b','c'])",
        "1 | a ; 2 | b ; NULL | c",
    ),
    (
        "SELECT (array[1,2,3])[2], (string_to_array('a,b', ','))[1]",
        "2 | a",
    ),
    (
        "SELECT x FROM unnest(array[3,1,2]) x ORDER BY x",
        "1 ; 2 ; 3",
    ),
    (
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY sum) FROM pay",
        "150",
    ),
    (
        "SELECT ntile(3) OVER (ORDER BY no), lag(no, 1, 0) OVER (ORDER BY no) FROM pay ORDER BY no LIMIT 3",
        "1 | 0 ; 1 | 1 ; 1 | 2",
    ),
    (
        "SELECT CASE dept WHEN 'a' THEN 1 WHEN 'b' THEN 2 ELSE 0 END c, count(*) FROM pay GROUP BY c ORDER BY c",
        "0 | 1 ; 1 | 3 ; 2 | 3",
    ),
    (
        "SELECT no FROM pay ORDER BY CASE WHEN dept = 'b' THEN 0 ELSE 1 END, no LIMIT 3",
        "4 ; 5 ; 7",
    ),
    (
        "SELECT no FROM pay ORDER BY dept NULLS FIRST, no DESC OFFSET 1 ROWS FETCH NEXT 2 ROWS ONLY",
        "3 ; 2",
    ),
    ("SELECT EXISTS (SELECT 1 FROM pay WHERE no = 9)", "f"),
    (
        "SELECT (SELECT max(no) FROM pay) - no FROM pay ORDER BY no LIMIT 2",
        "6 ; 5",
    ),
    ("VALUES (1, 'a'), (2, 'b') ORDER BY 1 DESC", "2 | b ; 1 | a"),
    (
        "SELECT * FROM pay WHERE no = 1 UNION ALL SELECT * FROM pay WHERE no = 1",
        "1 | a | ann | 100 | 2026-01-01 | 1.5 ; 1 | a | ann | 100 | 2026-01-01 | 1.5",
    ),
    (
        "SELECT extract(dow FROM date '2026-01-04'), extract(week FROM date '2026-01-04'), to_char(date '2026-01-04', 'IYYY-IW Day')",
        "0 | 1 | 2026-01 Sunday   ",
    ),
    (
        "SELECT date_bin('15 minutes', timestamp '2026-01-01 10:07', timestamp '2026-01-01')",
        "2026-01-01 10:00:00",
    ),
    (
        "SELECT width_bucket(5, 0, 10, 5), greatest(1, NULL, 3), nullif(1, 1)",
        "3 | 3 | NULL",
    ),
    (
        "SELECT format('%s-%I-%L', 'a', 'b c', 'd''e'), quote_ident('a b'), quote_literal('a''b')",
        r#"a-"b c"-'d''e' | "a b" | 'a''b'"#,
    ),
    (
        r"SELECT regexp_replace('abc', '(b)', '[\1]'), regexp_split_to_array('a1b2', '\d'), split_part('a.b.c', '.', -1)",
        r#"a[b]c | {a,b,""} | c"#,
    ),
    (
        "SELECT encode('abc'::bytea, 'hex'), decode('616263', 'hex'), md5('a'), sha256('a'::bytea)",
        r"616263 | \x616263 | 0cc175b9c0f1b6a831c399e269772661 | \xca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb",
    ),
    ("SELECT sum(no) FROM pay GROUP BY ()", "28"),
    (
        "SELECT dept, sum(sum) FROM pay GROUP BY ROLLUP (dept) ORDER BY GROUPING(dept), dept",
        "a | 500 ; b | 125 ; NULL | 300 ; NULL | 925",
    ),
    (
        "SELECT count(*) FROM pay p, LATERAL (SELECT * FROM pay q WHERE q.dept = p.dept ORDER BY q.no LIMIT 1) x",
        "6",
    ),
    (
        "SELECT p.no, x.n FROM pay p CROSS JOIN LATERAL (SELECT count(*) n FROM pay q WHERE q.sum > p.sum) x ORDER BY p.no LIMIT 3",
        "1 | 3 ; 2 | 1 ; 3 | 1",
    ),
    (r#"SELECT 'a' < 'B', 'a' COLLATE "C" < 'B'"#, "f | f"),
    (
        "SELECT 'x' || 1 || NULL, concat('x', 1, NULL), concat_ws(',', 'a', NULL, 'b')",
        "NULL | x1 | a,b",
    ),
    (
        "SELECT 5::text || 'a', 1.0::int, '1'::int + 1, 1::bool, 'yes'::bool",
        "5a | 1 | 2 | t | t",
    ),
    (
        "SELECT CAST('2026-01-01' AS timestamp) + 2 * interval '1 hour'",
        "2026-01-01 02:00:00",
    ),
    (
        "SELECT array_length(array[1,2], 1), cardinality(array[1,2]), array[1,2] || 3, array_position(array[1,2], 2), array_remove(array[1,2,1], 1)",
        "2 | 2 | {1,2,3} | 2 | {2}",
    ),
    ("SELECT ROW_NUMBER() OVER () FROM pay LIMIT 2", "1 ; 2"),
    (
        "SELECT p.dept, p.who FROM pay p WHERE p.sum = (SELECT max(q.sum) FROM pay q WHERE q.dept = p.dept) ORDER BY p.no",
        "a | bob ; a | cid ; b | gus",
    ),
    (
        "SELECT sum(sum) FILTER (WHERE dept = 'a') a, sum(sum) FILTER (WHERE dept = 'b') b FROM pay",
        "500 | 125",
    ),
    (
        r#"SELECT json_value('{"a":1}', '$.a'), json_value('{"a":"x"}', '$.a'), json_value('{"a":null}', '$.a'), json_value('{"a":true}', '$.a'), json_value('{}', '$.a')"#,
        "1 | x | NULL | t | NULL",
    ),
    (
        r#"SELECT json_value('{"a":[1,2]}', '$.a'), json_value('{"a":[1,2]}', '$.a[*]')"#,
        "NULL | NULL",
    ),
    ("SELECT json_value('{}', '$.a' ERROR ON ERROR)", "NULL"),
    (
        "SELECT json_value('{}', '$.a' DEFAULT 'none' ON EMPTY), json_value('{}', 'strict $.a' DEFAULT 'none' ON EMPTY), json_value('{}', 'strict $.a' DEFAULT 'bad' ON ERROR)",
        "none | NULL | bad",
    ),
    (
        r#"SELECT json_value('{"a":"12"}', '$.a' RETURNING int) + 1, json_value('{"a":1.5}', '$.a' RETURNING numeric), json_value('{"a":1.5}', '$.a' RETURNING int)"#,
        "13 | 1.5 | NULL",
    ),
    (
        r#"SELECT json_value('{"a":"x"}', '$.a' RETURNING int), json_value('{"a":"x"}', '$.a' RETURNING int DEFAULT -1 ON ERROR), json_value('{}', '$.a' RETURNING int DEFAULT 0 ON EMPTY)"#,
        "NULL | -1 | 0",
    ),
    (
        r#"SELECT json_value('{"a":"2026-01-02"}', '$.a' RETURNING date), json_value('{"a":"2026-01-02 03:04"}', '$.a' RETURNING timestamp), json_value('{"a":"t"}', '$.a' RETURNING boolean), json_value('{"a":true}', '$.a' RETURNING boolean), json_value('{"a":1}', '$.a' RETURNING boolean)"#,
        "2026-01-02 | 2026-01-02 03:04:00 | t | t | t",
    ),
    (
        r#"SELECT json_value('{"a":"x"}', '$.a' RETURNING jsonb), json_value('{"a":1}', '$.a' RETURNING json)"#,
        r#""x" | 1"#,
    ),
    (
        r#"SELECT json_value('[1,2,3]', '$[$i]' PASSING 1 AS i), json_value('[1,2,3]', '$[*] ? (@ > $x)' PASSING 2 AS x), json_value('["a","b"]', '$[*] ? (@ == $x)' PASSING 'b' AS x)"#,
        "2 | 3 | b",
    ),
    (
        r#"SELECT json_value(NULL, '$.a'), json_value(NULL, '$.a' DEFAULT 'z' ON EMPTY), json_value('{"a":1}', NULL)"#,
        "NULL | NULL | NULL",
    ),
    (
        r#"SELECT json_value('{"a":"abcdef"}', '$.a' RETURNING varchar(3)), json_value('{"a":"abcdef"}', '$.a' RETURNING char(3))"#,
        "NULL | NULL",
    ),
    (
        r#"SELECT json_query('{"a":[1,2]}', '$.a'), json_query('{"a":[1,2]}', '$.a[*]'), json_query('{"a":[1,2]}', '$.a[*]' WITH WRAPPER), json_query('{"a":[1,2]}', '$.a' WITH WRAPPER), json_query('{"a":[1,2]}', '$.a' WITH CONDITIONAL WRAPPER), json_query('{"a":1}', '$.a' WITH CONDITIONAL ARRAY WRAPPER), json_query('{"a":1}', '$.a' WITH UNCONDITIONAL WRAPPER)"#,
        "[1, 2] | NULL | [1, 2] | [[1, 2]] | [1, 2] | 1 | [1]",
    ),
    (
        r#"SELECT json_query('{"a":"x"}', '$.a'), json_query('{"a":"x"}', '$.a' OMIT QUOTES), json_query('{"a":"x"}', '$.a' RETURNING text), json_query('{"a":"x"}', '$.a' RETURNING text OMIT QUOTES), json_query('{"a":"x"}', '$.a' RETURNING text KEEP QUOTES ON SCALAR STRING)"#,
        r#""x" | NULL | "x" | x | "x""#,
    ),
    (
        r#"SELECT json_query('{"a":"[1]"}', '$.a' OMIT QUOTES), json_query('{"a":null}', '$.a'), json_query('{"a":null}', '$.a' RETURNING text)"#,
        "[1] | null | null",
    ),
    (
        "SELECT json_query('{}', '$.a'), json_query('{}', '$.a' EMPTY ON EMPTY), json_query('{}', '$.a' EMPTY ARRAY ON EMPTY), json_query('{}', '$.a' EMPTY OBJECT ON EMPTY), json_query('{}', '$.a' DEFAULT '[7]' ON EMPTY), json_query('{}', '$.a' WITH WRAPPER), json_query('{}', '$.a' WITH WRAPPER EMPTY ARRAY ON EMPTY)",
        "NULL | [] | [] | {} | [7] | NULL | []",
    ),
    (
        r#"SELECT json_query('{}', 'strict $.a' EMPTY OBJECT ON ERROR), json_query('[1,2]', '$[*]' EMPTY ARRAY ON ERROR), json_query('[1,2]', '$[*]' DEFAULT '"d"' ON ERROR)"#,
        r#"{} | [] | "d""#,
    ),
    (
        r#"SELECT json_query('{"a":[1,2]}', '$.a' RETURNING int[]), json_query('{"a":["x","y"]}', '$.a' RETURNING text[]), json_query('{"a":["x","y"]}', '$.a' RETURNING int[])"#,
        "{1,2} | {x,y} | NULL",
    ),
    (
        r#"SELECT json_query('{"a":5}', '$.a' RETURNING int), json_query('{"a":"5"}', '$.a' RETURNING int)"#,
        "5 | NULL",
    ),
    (
        r#"SELECT json_exists('{"a":1}', '$.a'), json_exists('{"a":1}', '$.b'), json_exists('{"a":1}', 'strict $.b'), json_exists('{"a":1}', 'strict $.b' TRUE ON ERROR), json_exists('{"a":1}', 'strict $.b' UNKNOWN ON ERROR)"#,
        "t | f | f | t | NULL",
    ),
    (
        r#"SELECT json_exists('{"a":1}', 'strict $.b' FALSE ON ERROR)"#,
        "f",
    ),
    (
        r#"SELECT json_exists('[1,2]', '$[*] ? (@ > $x)' PASSING 1 AS x), json_exists(NULL, '$'), json_exists('{"a":null}', '$.a')"#,
        "t | NULL | t",
    ),
    (
        "SELECT no, json_value(jsonb_build_object('w', who, 's', sum), '$.s' RETURNING int) FROM pay ORDER BY no LIMIT 2",
        "1 | 100 ; 2 | 200",
    ),
    (
        "SELECT who FROM pay WHERE json_exists(jsonb_build_object('s', sum), '$ ? (@.s > $m)' PASSING 150 AS m) ORDER BY no",
        "bob ; cid ; fay",
    ),
    (
        r#"SELECT json_value('{"a":{"b":2}}', '$.a.b' RETURNING bigint NULL ON EMPTY ERROR ON ERROR)"#,
        "2",
    ),
    (
        r#"SELECT json_value('{"a":1}', '$.a' RETURNING int NULL ON EMPTY NULL ON ERROR), json_value('{"a":1}' FORMAT JSON, '$.a')"#,
        "1 | 1",
    ),
    (
        r#"SELECT json_query('{"a":1}', '$' RETURNING json), json_query('{"a":1}', '$' RETURNING jsonb), json_query('{"a":{"b":1}}', '$.a' RETURNING varchar(4))"#,
        r#"{"a": 1} | {"a": 1} | NULL"#,
    ),
    (
        "SELECT pg_typeof(json_value('1','$')), pg_typeof(json_query('1','$')), pg_typeof(json_exists('1','$')), pg_typeof(json_value('1','$' RETURNING int))",
        "text | jsonb | boolean | integer",
    ),
    (
        r#"SELECT x.* FROM json_table('[{"a":1,"b":"x"},{"a":2}]', '$[*]' COLUMNS (id FOR ORDINALITY, a int PATH '$.a', b text)) x"#,
        "1 | 1 | x ; 2 | 2 | NULL",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":1,"n":[5,6]},{"a":2}]', '$[*]' COLUMNS (a int, NESTED PATH '$.n[*]' COLUMNS (n int PATH '$'))) x"#,
        "1 | 5 ; 1 | 6 ; 2 | NULL",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":1},{"a":"q"}]', '$[*]' COLUMNS (a int DEFAULT 0 ON ERROR, h boolean EXISTS PATH '$.a', j jsonb PATH '$', z text PATH '$.z' DEFAULT 'zz' ON EMPTY)) x"#,
        r#"1 | t | {"a": 1} | zz ; 0 | t | {"a": "q"} | zz"#,
    ),
    (
        r#"SELECT * FROM json_table('[{"a":"x"}]','$[*]' COLUMNS(a int) ERROR ON ERROR) x"#,
        "NULL",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":"x"}]','$[*]' COLUMNS(a int)) x"#,
        "NULL",
    ),
    (
        r#"SELECT * FROM json_table('[{"b":"x"}]','strict $[*]' COLUMNS(a int PATH 'strict $.a') ERROR ON ERROR) x"#,
        "NULL",
    ),
    (
        r#"SELECT * FROM json_table('{"a":1}','strict $[*]' COLUMNS(a int)) x"#,
        "",
    ),
    (
        r#"SELECT * FROM json_table('{"a":1}','strict $[*]' COLUMNS(a int) EMPTY ON ERROR) x"#,
        "",
    ),
    (
        r#"SELECT * FROM json_table('[1,null,"x"]','$[*]' COLUMNS(i FOR ORDINALITY, v text PATH '$', q jsonb PATH '$', e boolean EXISTS PATH '$', w int EXISTS PATH '$.z', t text EXISTS PATH '$')) x"#,
        r#"1 | 1 | 1 | t | 0 | true ; 2 | NULL | null | t | 0 | true ; 3 | x | "x" | t | 0 | true"#,
    ),
    ("SELECT * FROM json_table(NULL,'$[*]' COLUMNS(a int)) x", ""),
    ("SELECT * FROM json_table('[]','$[*]' COLUMNS(a int)) x", ""),
    (
        r#"SELECT * FROM json_table('[{"p":1,"n":[5,6],"m":["u"]},{"p":2},{"p":3,"m":["v","w"]}]','$[*]' COLUMNS(p int, NESTED PATH '$.n[*]' COLUMNS (ni FOR ORDINALITY, n int PATH '$'), last text PATH '$.p', NESTED '$.m[*]' AS mm COLUMNS (mi FOR ORDINALITY, m text PATH '$'))) x"#,
        "1 | 1 | 1 | 5 | NULL | NULL ; 1 | 1 | 2 | 6 | NULL | NULL ; 1 | 1 | NULL | NULL | 1 | u ; 2 | 2 | NULL | NULL | NULL | NULL ; 3 | 3 | NULL | NULL | 1 | v ; 3 | 3 | NULL | NULL | 2 | w",
    ),
    (
        r#"SELECT * FROM json_table('[{"o":[{"k":1,"l":[7,8]},{"k":2}]}]','$[*]' COLUMNS(NESTED PATH '$.o[*]' COLUMNS (k int, NESTED PATH '$.l[*]' COLUMNS (l int PATH '$')))) x"#,
        "1 | 7 ; 1 | 8 ; 2 | NULL",
    ),
    (
        "SELECT p.no, x.* FROM pay p, json_table(jsonb_build_array(p.sum, p.no), '$[*]' COLUMNS(i FOR ORDINALITY, v int PATH '$')) x WHERE p.no < 3 ORDER BY 1, 2",
        "1 | 1 | 100 ; 1 | 2 | 1 ; 2 | 1 | 200 ; 2 | 2 | 2",
    ),
    (
        "SELECT p.no, x.v FROM pay p LEFT JOIN json_table(jsonb_build_array(p.sum), '$[*] ? (@ > 100)' COLUMNS(v int PATH '$')) x ON true ORDER BY 1",
        "1 | NULL ; 2 | 200 ; 3 | 200 ; 4 | NULL ; 5 | NULL ; 6 | 300 ; 7 | NULL",
    ),
    (
        "SELECT * FROM json_table('[1,2,3]','$[*] ? (@ > $m)' PASSING 1 AS m COLUMNS(v int PATH '$', d int PATH '$ ? (@ > $m + 1)')) x",
        "2 | NULL ; 3 | 3",
    ),
    (
        r#"SELECT * FROM json_table('[{"a b":1,"q\"z":2}]','$[*]' COLUMNS("a b" int, "q""z" int)) x"#,
        "1 | 2",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":[1,2]}]','$[*]' COLUMNS(a int[], b jsonb PATH '$.a[*]' WITH WRAPPER, c text PATH '$.a' , d text FORMAT JSON PATH '$.a', e text PATH '$.a' WITH WRAPPER)) x"#,
        "{1,2} | [1, 2] | NULL | [1, 2] | [[1, 2]]",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":"s"}]','$[*]' COLUMNS(a text PATH '$.a' OMIT QUOTES, b text PATH '$.a' KEEP QUOTES, c jsonb PATH '$.a' OMIT QUOTES)) x"#,
        r#"s | "s" | NULL"#,
    ),
    (
        r#"SELECT * FROM json_table('[{"A":1,"a":2}]','$[*]' COLUMNS(A int, "A" int)) x"#,
        "2 | 1",
    ),
    (
        r#"SELECT * FROM json_table('[{"a":1}]','$[*]' AS root COLUMNS(a int)) x"#,
        "1",
    ),
    (
        "SELECT count(*), sum(v) FROM json_table('[1,2,3]','$[*]' COLUMNS(v int PATH '$'))",
        "3 | 6",
    ),
    (
        r#"SELECT json_query('{"a":null}','$.a' RETURNING int), json_value('{"a":null}','$.a' RETURNING int DEFAULT 3 ON EMPTY)"#,
        "NULL | NULL",
    ),
    (
        r#"SELECT json_value('{"a":{"b":1}}','$.a' RETURNING jsonb), json_value('{"a":null}','$.a' RETURNING jsonb), json_value('{"a":"t"}','$.a' RETURNING jsonb DEFAULT '"d"' ON ERROR)"#,
        r#"NULL | NULL | "t""#,
    ),
    (
        r#"SELECT json_value('{"a":[1]}','$.a' RETURNING int[]), json_value('{"a":"{1,2}"}','$.a' RETURNING int[])"#,
        "NULL | {1,2}",
    ),
    (
        r#"SELECT json_value('"x"','$' RETURNING int DEFAULT 1.7 ON ERROR), json_value('[]','$' DEFAULT 7 ON ERROR)"#,
        "2 | 7",
    ),
    (
        r#"SELECT json_value('"x"','$' RETURNING int DEFAULT '12' ON ERROR)"#,
        "12",
    ),
    (
        "SELECT json_query('1','$' WITHOUT WRAPPER OMIT QUOTES), json_query('1','$' WITHOUT ARRAY WRAPPER), json_query('[1]','$' WITH ARRAY WRAPPER)",
        "1 | 1 | [[1]]",
    ),
    ("SELECT json_query('1','$' WITH WRAPPER KEEP QUOTES)", "[1]"),
    (
        "SELECT json_query('1','$' RETURNING timestamp WITH WRAPPER)",
        "NULL",
    ),
    (
        r#"SELECT json_value('"2026-01-02 03:04+02"','$' RETURNING timestamptz)"#,
        "2026-01-02 01:04:00+00",
    ),
    (
        r#"SELECT json_value('123456789012','$' RETURNING int), json_value('123456789012','$' RETURNING bigint), json_value('1.25','$' RETURNING float8), json_value('" 7 "','$' RETURNING int), json_value('"yes"','$' RETURNING bool), json_value('1.255','$' RETURNING numeric(5,2))"#,
        "NULL | 123456789012 | 1.25 | 7 | t | 1.26",
    ),
    (
        r#"SELECT json_scalar(1.5), json_scalar(date '2026-01-02'), json_serialize('{"a": 1}' RETURNING text), json('[1, 2]')"#,
        r#"1.5 | "2026-01-02" | {"a": 1} | [1, 2]"#,
    ),
    (
        "SELECT json_exists(jsonb '[1,2]', '$[*] ? (@ == $a || @ == $b)' PASSING 5 AS a, 2 AS b)",
        "t",
    ),
    (
        r#"SELECT json_value('{"A":5}','$.A' PASSING 1 AS "Xy"), json_value('{}','$Xy' PASSING 1 AS "Xy"), json_value('{}','$xy' PASSING 1 AS Xy)"#,
        "5 | 1 | 1",
    ),
    (
        r#"SELECT json_value('{"a":1}','$.a') AS v, json_exists('1','$') AS e"#,
        "1 | t",
    ),
    (
        r#"SELECT 1 WHERE json_value('{"a":1}','$.a') = '1' AND json_value('{"a":1}','$.a' RETURNING int) = 1"#,
        "1",
    ),
    (
        r#"SELECT json_value('{"a":1}','$.a' RETURNING int) + 1, json_value('{"a":"q"}','$.a') || 'z', length(json_value('{"a":"q"}','$.a'))"#,
        "2 | qz | 1",
    ),
    (
        "SELECT json_value(jsonb_build_object('a', p.who), ('$.' || 'a')::jsonpath) FROM pay p WHERE no = 1",
        "ann",
    ),
    (
        r#"SELECT json_query('[{"a":1},null,[1]]','$' returning text[]), json_query('[{"a":1},null,true]','$' returning text[]), json_query('["a"]','$' returning jsonb[])"#,
        r#"{"{\"a\": 1}",NULL,[1]} | {"{\"a\": 1}",NULL,true} | {"\"a\""}"#,
    ),
    (
        "SELECT json_query('[[1,2],[3]]','$' returning int[]), json_query('null','$' returning int[]), json_query('[]','$' returning int[])",
        "NULL | NULL | {}",
    ),
    (
        r#"SELECT json_value('"x"','$' RETURNING date DEFAULT '2020-01-01' ON ERROR), json_query('{}','$.a' RETURNING int[] DEFAULT '{1,2}' ON EMPTY), json_query('{}','$.a' RETURNING text EMPTY ON EMPTY)"#,
        "2020-01-01 | {1,2} | []",
    ),
    (
        "SELECT p.no, json_value('[5,6]', '$[*] ? (@ == $k)' PASSING p.no + 4 AS k RETURNING int DEFAULT -1 ON EMPTY) FROM pay p WHERE no < 4 ORDER BY 1",
        "1 | 5 ; 2 | 6 ; 3 | -1",
    ),
    (
        r#"SELECT json_value(d.j, '$.k') FROM (VALUES ('{"k":1}'), ('{"k":[1]}'), (NULL)) d(j)"#,
        "1 ; NULL ; NULL",
    ),
    (
        "SELECT count(*) FROM pay WHERE json_value(jsonb_build_object('d', dept), '$.d') = 'dev'",
        "0",
    ),
    (
        "SELECT dept, sum(json_value(jsonb_build_object('s', sum), '$.s' RETURNING int)) FROM pay GROUP BY dept ORDER BY 1",
        "a | 500 ; b | 125 ; NULL | 300",
    ),
    (
        r#"SELECT json_value('{"timestamp":"2026-01-02 03:04:05"}', '$.timestamp' RETURNING timestamp without time zone), json_value('"03:04"','$' RETURNING time with time zone) IS NULL"#,
        "2026-01-02 03:04:05 | f",
    ),
    (
        r#"SELECT jt.dept, sum(jt.v) FROM json_table('[{"dept":"a","v":1},{"dept":"b","v":2},{"dept":"a","v":3}]','$[*]' COLUMNS(dept text, v int)) AS jt GROUP BY jt.dept ORDER BY 1"#,
        "a | 4 ; b | 2",
    ),
    (
        r#"SELECT jt.x, jt.y FROM json_table('[[1,"a"],[2,"b"]]','$[*]' COLUMNS(p int PATH '$[0]', q text PATH '$[1]')) AS jt(x, y) ORDER BY x DESC"#,
        "2 | b ; 1 | a",
    ),
    (
        r#"SELECT p.who, j.n FROM pay p JOIN json_table('[{"no":1,"n":"one"},{"no":3,"n":"three"}]','$[*]' COLUMNS(no int, n text)) j ON j.no = p.no ORDER BY 1"#,
        "ann | one ; cid | three",
    ),
    (
        r#"SELECT * FROM json_table('{"a":[{"b":[{"c":[1,2]},{"c":[3]}]},{"b":[]}]}','$.a[*]' COLUMNS(i FOR ORDINALITY, NESTED '$.b[*]' COLUMNS(j FOR ORDINALITY, NESTED '$.c[*]' COLUMNS(c int PATH '$'), NESTED '$.d[*]' COLUMNS(d int PATH '$')))) x"#,
        "1 | 1 | 1 | NULL ; 1 | 1 | 2 | NULL ; 1 | 2 | 3 | NULL ; 2 | NULL | NULL | NULL",
    ),
    (
        "SELECT * FROM json_table('[1,2]','$[*]' PASSING 5 AS a COLUMNS(v int PATH '$', NESTED PATH '$ ? (@ < $a)' COLUMNS(w int PATH '$ + $a'))) x",
        "1 | 6 ; 2 | 7",
    ),
    (
        "SELECT p.no, (SELECT max(v) FROM json_table(jsonb_build_array(p.no, p.sum),'$[*]' COLUMNS(v int PATH '$')) j) FROM pay p ORDER BY 1 LIMIT 3",
        "1 | 100 ; 2 | 200 ; 3 | 200",
    ),
    (
        "SELECT * FROM json_table('[1]','$[*]' COLUMNS(v int PATH '$', b text EXISTS PATH '$', c text EXISTS PATH 'strict $.q' UNKNOWN ON ERROR, d int EXISTS PATH 'strict $.q' TRUE ON ERROR)) x",
        "1 | true | NULL | 1",
    ),
    (
        r#"SELECT json_value('{"a":1}','$.a') WHERE json_exists('{"a":1}','$.a') AND NOT json_exists('{"a":1}','$.b')"#,
        "1",
    ),
    (
        "SELECT json, json_value FROM (SELECT 1 AS json, 2 AS json_value) x",
        "1 | 2",
    ),
    (
        "SELECT * FROM (SELECT v FROM json_table('[3,1,2]','$[*]' COLUMNS(v int PATH '$')) t) u ORDER BY v",
        "1 ; 2 ; 3",
    ),
    (
        "SELECT json_serialize('[1]' FORMAT JSON), json('[1]' FORMAT JSON), json_scalar('a'::text)",
        r#"[1] | [1] | "a""#,
    ),
    (
        r#"SELECT json_value('["2026-01-02"]','$[0]' RETURNING date) + 1"#,
        "2026-01-03",
    ),
    (
        r#"SELECT json_value('5','$' RETURNING smallint), json_value('5','$' RETURNING oid), json_value('"\\x41"','$' RETURNING bytea), json_value('1e2','$' RETURNING int)"#,
        r"5 | 5 | \x41 | 100",
    ),
    (
        "SELECT 1.7::int, 2.5::int, 3.5::int, (sum*1.0+0.7)::int FROM pay WHERE no=1",
        "2 | 3 | 4 | 101",
    ),
    ("SELECT 1.7::numeric::bigint, 1.5::float8::int", "2 | 2"),
    (
        "SELECT 2.5::float8::int, '2.5'::jsonb::int, '3.5'::jsonb::int, -2.5::numeric::int, 1.5::float8::bigint, array[1.5,2.5]::int[], '7'::jsonb::int",
        "2 | 3 | 4 | -3 | 2 | {2,3} | 7",
    ),
    (
        "SELECT cast(avg(sum) AS int), cast(sum(sum)*1.0/7 AS int), count(*)::int FROM pay",
        "154 | 132 | 7",
    ),
    (
        "SELECT no, rate::int, (rate*10)::smallint, who::text FROM pay ORDER BY no",
        "1 | 2 | 15 | ann ; 2 | 2 | 25 | bob ; 3 | NULL | NULL | cid ; 4 | 0 | 5 | dan ; 5 | 4 | 40 | eve ; 6 | 8 | 80 | fay ; 7 | 16 | 160 | gus",
    ),
    (
        "SELECT dept, avg(rate)::int FROM pay GROUP BY dept ORDER BY dept",
        "a | 2 ; b | 7 ; NULL | 8",
    ),
    (
        "SELECT no FROM pay ORDER BY rate::int NULLS LAST, no",
        "4 ; 1 ; 2 ; 5 ; 6 ; 7 ; 3",
    ),
    (
        "SELECT (CASE WHEN no > 2 THEN 1.5 ELSE 2 END)::int FROM pay ORDER BY no",
        "2 ; 2 ; 2 ; 2 ; 2 ; 2 ; 2",
    ),
    (
        "SELECT dept, max(rate)::int, sum(rate::int) FROM pay GROUP BY dept HAVING avg(rate)::int > 1 ORDER BY 1",
        "a | 2 | 4 ; b | 16 | 20 ; NULL | 8 | 8",
    ),
    (
        "SELECT x::int FROM (VALUES (1.5), (2.4), (NULL)) v(x)",
        "2 ; 2 ; NULL",
    ),
    (
        "SELECT (no || ' days')::interval FROM pay ORDER BY no LIMIT 2",
        "1 day ; 2 days",
    ),
    ("SELECT (time '13:05')::interval", "13:05:00"),
    ("SELECT (interval '-1 hour')::time", "23:00:00"),
    (
        "SELECT ('10:20'::text)::time, ('2026-01-01'::text)::date, ('2026-01-01 1:2'::text)::timestamp",
        "10:20:00 | 2026-01-01 | 2026-01-01 01:02:00",
    ),
    ("SELECT (who || '1')::text::int FROM pay LIMIT 0", ""),
    (
        "SELECT (' 12 '::text)::int, ('1e3'::text)::float8, ('1e3'::text)::numeric, ('-0.5'::text)::numeric",
        "12 | 1000 | 1000 | -0.5",
    ),
    (
        "SELECT ('{1,2}'::text)::int[], (ARRAY['1','2'])::int[], (ARRAY[1.7,2.2])::int[], (ARRAY[1,2])::text[]",
        "{1,2} | {1,2} | {2,2} | {1,2}",
    ),
    (
        "SELECT ('{{1,2},{3,4}}'::text)::int[], '{{1,2}}'::int[] || ARRAY[3,4], ARRAY[1,2] || '{{3,4}}'::int[], '{{a,b}}'::text[] || '{c,d}'::text[], array_cat(ARRAY[[1,2]], ARRAY[3,4])",
        "{{1,2},{3,4}} | {{1,2},{3,4}} | {{1,2},{3,4}} | {{a,b},{c,d}} | {{1,2},{3,4}}",
    ),
    ("SELECT unnest('{{1,2},{3,4}}'::int[])", "1 ; 2 ; 3 ; 4"),
    (
        "SELECT * FROM unnest(ARRAY[[1,2],[3,4]]) WITH ORDINALITY",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 4",
    ),
    (
        "SELECT a::bigint[], a::text[] FROM (VALUES ('{{1,2},{3,4}}'::int[])) v(a)",
        "{{1,2},{3,4}} | {{1,2},{3,4}}",
    ),
    (
        "SELECT 3 = ANY ('{{1,2},{3,4}}'::int[]), 5 = ALL ('{{1,2},{3,4}}'::int[]), 3 = ANY ('{{1,2},{3,4}}')",
        "t | f | t",
    ),
    (
        r"SELECT ('\x4142'::text)::bytea, 'AB'::bytea::text",
        r"\x4142 | \x4142",
    ),
    (
        "SELECT 'Jan 5, 2026'::text::date, '20260105'::text::date, '5-Jan-2026'::text::date",
        "2026-01-05 | 2026-01-05 | 2026-01-05",
    ),
    (
        "SELECT make_interval(days => no) FROM pay ORDER BY no LIMIT 1",
        "1 day",
    ),
    (
        "SELECT made + no * interval '1 day', made + (no || ' month')::interval FROM pay ORDER BY no LIMIT 2",
        "2026-01-02 00:00:00 | 2026-02-01 00:00:00 ; 2026-01-05 00:00:00 | 2026-03-03 00:00:00",
    ),
    (
        "SELECT time '10:20' * 2, time '10:20' / 2, 2 * time '10:20'",
        "20:40:00 | 05:10:00 | 20:40:00",
    ),
    (
        "SELECT to_timestamp('2026-01-05 10', 'YYYY-MM-DD HH24')::date, to_date('05/01/2026','DD/MM/YYYY')",
        "2026-01-05 | 2026-01-05",
    ),
    ("SELECT '5 Jan 2026'::date", "2026-01-05"),
    ("SELECT '2026-Jan-05'::date", "2026-01-05"),
    ("SELECT '2026 Jan 5'::date", "2026-01-05"),
    (
        "SELECT 'Mon, 05 Jan 2026 10:20:30 GMT'::timestamptz",
        "2026-01-05 10:20:30+00",
    ),
    (
        "SELECT 'Mon Jan  5 10:20:30 2026'::timestamp",
        "2026-01-05 10:20:30",
    ),
    (
        "SELECT '5 january 2026 3:04 PM'::timestamp",
        "2026-01-05 15:04:00",
    ),
    ("SELECT '20260105'::date", "2026-01-05"),
    ("SELECT '20260105 102030'::timestamp", "2026-01-05 10:20:30"),
    (
        "SELECT '20260105T102030Z'::timestamptz",
        "2026-01-05 10:20:30+00",
    ),
    ("SELECT '1/5/2026'::date", "2026-01-05"),
    ("SELECT '1-5-2026'::date", "2026-01-05"),
    ("SELECT '2026/1/5'::date", "2026-01-05"),
    ("SELECT '2026-1-5 1:2'::timestamp", "2026-01-05 01:02:00"),
    (
        "SELECT '2026-01-05 10:20 AM'::timestamp",
        "2026-01-05 10:20:00",
    ),
    (
        "SELECT '2026-01-05 10:20pm'::timestamp",
        "2026-01-05 22:20:00",
    ),
    ("SELECT 'Jan 5 44 BC'::date", "0044-01-05 BC"),
    ("SELECT '1:2'::time", "01:02:00"),
    ("SELECT '102030'::time", "10:20:30"),
    ("SELECT 'epoch'::timestamptz", "1970-01-01 00:00:00+00"),
    (
        "SELECT '2026-01-05 10:20:30 +09:00'::timestamptz",
        "2026-01-05 01:20:30+00",
    ),
    (
        "SELECT '2026-01-05 10:20:30+0900'::timestamptz",
        "2026-01-05 01:20:30+00",
    ),
    (
        "SELECT '2026-01-05 10:20:30 JST'::timestamptz",
        "2026-01-05 01:20:30+00",
    ),
    ("SELECT '2026-01-05 10:20'::date", "2026-01-05"),
    ("SELECT '12'::interval", "00:00:12"),
    ("SELECT '-12'::interval", "-00:00:12"),
    ("SELECT '1 day 2 hours ago'::interval", "-1 days -02:00:00"),
    ("SELECT '1 12:00'::interval", "1 day 12:00:00"),
    (
        "SELECT '1-2 3 4:05:06'::interval",
        "1 year 2 mons 3 days 04:05:06",
    ),
    (
        "SELECT '@ 1 day 2 hours ago'::interval",
        "-1 days -02:00:00",
    ),
    ("SELECT '1y 2mon 3w'::interval", "1 year 2 mons 21 days"),
    ("SELECT '1:2:3.5'::interval", "01:02:03.5"),
    ("SELECT '-1:30'::interval", "-01:30:00"),
    ("SELECT '5 ms 6 us'::interval", "00:00:00.005006"),
    ("SELECT '1.5 months'::interval", "1 mon 15 days"),
    ("SELECT 'P1DT2H'::interval", "1 day 02:00:00"),
    ("SELECT '+1 day'::interval", "1 day"),
    ("SELECT '1 hr 2 mins 3 secs'::interval", "01:02:03"),
    (
        "SELECT '['||to_char(1234.5, '9.99EEEE')||']'",
        "[ 1.23e+03]",
    ),
    ("SELECT '['||to_char(1234.5, '9EEEE')||']'", "[ 1e+03]"),
    (
        "SELECT '['||to_char(1234.5, '99.99EEEE')||']'",
        "[ 1.23e+03]",
    ),
    (
        "SELECT '['||to_char(-7.25, '9.999eeee')||']'",
        "[-7.250e+00]",
    ),
    (
        "SELECT '['||to_char(-7.25, '9999.9EEEE')||']'",
        "[-7.3e+00]",
    ),
    ("SELECT '['||to_char(0, '9.99EEEE')||']'", "[ 0.00e+00]"),
    ("SELECT '['||to_char(0, '9EEEE')||']'", "[ 0e+00]"),
    ("SELECT '['||to_char(0, '99.99EEEE')||']'", "[ 0.00e+00]"),
    ("SELECT '['||to_char(0.5, '9.999eeee')||']'", "[ 5.000e-01]"),
    ("SELECT '['||to_char(0.5, '9999.9EEEE')||']'", "[ 5.0e-01]"),
    (
        "SELECT '['||to_char(99.995, '9.99EEEE')||']'",
        "[ 10.00e+01]",
    ),
    ("SELECT '['||to_char(99.995, '9EEEE')||']'", "[ 10e+01]"),
    (
        "SELECT '['||to_char(99.995, '99.99EEEE')||']'",
        "[ 10.00e+01]",
    ),
    (
        "SELECT '['||to_char(-0.1, '9.999eeee')||']'",
        "[-1.000e-01]",
    ),
    ("SELECT '['||to_char(-0.1, '9999.9EEEE')||']'", "[-1.0e-01]"),
    (
        "SELECT '['||to_char(123456789, '9.99EEEE')||']'",
        "[ 1.23e+08]",
    ),
    ("SELECT '['||to_char(123456789, '9EEEE')||']'", "[ 1e+08]"),
    (
        "SELECT '['||to_char(123456789, '99.99EEEE')||']'",
        "[ 1.23e+08]",
    ),
    (
        "SELECT '['||to_char(0.00012345, '9.999eeee')||']'",
        "[ 1.235e-04]",
    ),
    (
        "SELECT '['||to_char(0.00012345, '9999.9EEEE')||']'",
        "[ 1.2e-04]",
    ),
    ("SELECT '['||to_char(1e30, '9.99EEEE')||']'", "[ 1.00e+30]"),
    ("SELECT '['||to_char(1e30, '9EEEE')||']'", "[ 1e+30]"),
    ("SELECT '['||to_char(1e30, '99.99EEEE')||']'", "[ 1.00e+30]"),
    ("SELECT '['||to_char(1, 'rn')||']'", "[              i]"),
    ("SELECT '['||to_char(1, 'fmrn')||']'", "[i]"),
    ("SELECT '['||to_char(4, 'rn')||']'", "[             iv]"),
    ("SELECT '['||to_char(4, 'fmrn')||']'", "[iv]"),
    ("SELECT '['||to_char(9, 'rn')||']'", "[             ix]"),
    ("SELECT '['||to_char(9, 'fmrn')||']'", "[ix]"),
    ("SELECT '['||to_char(14, 'rn')||']'", "[            xiv]"),
    ("SELECT '['||to_char(14, 'fmrn')||']'", "[xiv]"),
    ("SELECT '['||to_char(40, 'rn')||']'", "[             xl]"),
    ("SELECT '['||to_char(40, 'fmrn')||']'", "[xl]"),
    ("SELECT '['||to_char(90, 'rn')||']'", "[             xc]"),
    ("SELECT '['||to_char(90, 'fmrn')||']'", "[xc]"),
    ("SELECT '['||to_char(400, 'rn')||']'", "[             cd]"),
    ("SELECT '['||to_char(400, 'fmrn')||']'", "[cd]"),
    ("SELECT '['||to_char(1994, 'rn')||']'", "[        mcmxciv]"),
    ("SELECT '['||to_char(1994, 'fmrn')||']'", "[mcmxciv]"),
    ("SELECT '['||to_char(2026, 'rn')||']'", "[         mmxxvi]"),
    ("SELECT '['||to_char(2026, 'fmrn')||']'", "[mmxxvi]"),
    ("SELECT '['||to_char(3888, 'rn')||']'", "[mmmdccclxxxviii]"),
    (
        "SELECT '['||to_char(3888, 'fmrn')||']'",
        "[mmmdccclxxxviii]",
    ),
    ("SELECT '['||to_char(3999, 'rn')||']'", "[      mmmcmxcix]"),
    ("SELECT '['||to_char(3999, 'fmrn')||']'", "[mmmcmxcix]"),
    ("SELECT '['||to_char(4000, 'rn')||']'", "[###############]"),
    (
        "SELECT '['||to_char(4000, 'fmrn')||']'",
        "[###############]",
    ),
    ("SELECT '['||to_char(0, 'rn')||']'", "[###############]"),
    ("SELECT '['||to_char(0, 'fmrn')||']'", "[###############]"),
    ("SELECT '['||to_char(-5, 'rn')||']'", "[###############]"),
    ("SELECT '['||to_char(-5, 'fmrn')||']'", "[###############]"),
    ("SELECT '['||to_char(4.6, 'rn')||']'", "[              v]"),
    ("SELECT '['||to_char(4.6, 'fmrn')||']'", "[v]"),
    ("SELECT '['||to_char(0.4, 'rn')||']'", "[###############]"),
    ("SELECT '['||to_char(0.4, 'fmrn')||']'", "[###############]"),
    (
        "SELECT '['||to_char(3999.5, 'rn')||']'",
        "[###############]",
    ),
    (
        "SELECT '['||to_char(3999.5, 'fmrn')||']'",
        "[###############]",
    ),
    ("SELECT '['||to_char(12, '99V9')||']'", "[ 120]"),
    ("SELECT '['||to_char(12, 'FM99V99')||']'", "[1200]"),
    ("SELECT '['||to_char(12.45, '99V9')||']'", "[ 125]"),
    ("SELECT '['||to_char(12.45, 'FM99V99')||']'", "[1245]"),
    ("SELECT '['||to_char(12.456, '99V9')||']'", "[ 125]"),
    ("SELECT '['||to_char(12.456, 'FM99V99')||']'", "[1246]"),
    ("SELECT '['||to_char(-3.5, '99V9')||']'", "[ -35]"),
    ("SELECT '['||to_char(-3.5, 'FM99V99')||']'", "[-350]"),
    ("SELECT '['||to_char(0, '99V9')||']'", "[   0]"),
    ("SELECT '['||to_char(0, 'FM99V99')||']'", "[0]"),
    ("SELECT to_number('xiv','rn')", "14"),
    ("SELECT to_number('MMXXVI ','RN')", "2026"),
    (
        "SELECT EXISTS (SELECT * FROM pay WHERE no = 99), NOT EXISTS (SELECT 1 FROM pay)",
        "f | f",
    ),
    (
        "SELECT hashtext('a'), hashtext(''), hashtext('hello world'), hashtext('0123456789abcdef'), hashtext('日本語テキスト')",
        "1075015857 | -1477818771 | 1021725223 | 1934520157 | -1595187616",
    ),
    (
        "SELECT to_char(made, 'Mon DD, YYYY') FROM pay ORDER BY no LIMIT 2",
        "Jan 01, 2026 ; Jan 03, 2026",
    ),
    (
        "SELECT generate_series('2026-01-01'::date, '2026-01-03'::date, '1 day')::date",
        "2026-01-01 ; 2026-01-02 ; 2026-01-03",
    ),
    (
        "SELECT coalesce(nullif(trim(who), ''), 'none') FROM pay ORDER BY no LIMIT 3",
        "ann ; bob ; cid",
    ),
    (
        "SELECT DISTINCT ON (dept) dept, who, sum FROM pay ORDER BY dept, sum DESC, no",
        "a | bob | 200 ; b | eve | NULL ; NULL | fay | 300",
    ),
    (
        "SELECT * FROM unnest(ARRAY[1,2], ARRAY['a','b']) WITH ORDINALITY AS t(a, b, n)",
        "1 | a | 1 ; 2 | b | 2",
    ),
    (
        "SELECT array_position(ARRAY['a','b'], 'b'), array_remove(ARRAY[1,2,1], 1), array_length(ARRAY[1,2], 1), cardinality(ARRAY[[1,2],[3,4]])",
        "2 | {2} | 2 | 4",
    ),
    (
        "SELECT string_agg(DISTINCT dept, ',' ORDER BY dept) FROM pay",
        "a,b",
    ),
    (
        "SELECT no FROM pay WHERE sum > ALL (SELECT sum FROM pay WHERE dept = 'b') ORDER BY no",
        "",
    ),
    (
        "SELECT no FROM pay WHERE who NOT LIKE ALL (ARRAY['a%', 'b%']) ORDER BY no",
        "3 ; 4 ; 5 ; 6 ; 7",
    ),
    (
        "SELECT no, CASE dept WHEN 'a' THEN 1 WHEN 'b' THEN 2 ELSE 0 END FROM pay ORDER BY 2 DESC, 1",
        "4 | 2 ; 5 | 2 ; 7 | 2 ; 1 | 1 ; 2 | 1 ; 3 | 1 ; 6 | 0",
    ),
    (
        "SELECT encode(sha256('a'), 'hex'), encode('a'::bytea, 'base64'), decode('YQ==', 'base64')",
        r"ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb | YQ== | \x61",
    ),
    (
        "SELECT * FROM (VALUES (1, 'a'), (2, 'b')) AS t(n, s) JOIN pay p ON p.no = t.n ORDER BY n",
        "1 | a | 1 | a | ann | 100 | 2026-01-01 | 1.5 ; 2 | b | 2 | a | bob | 200 | 2026-01-03 | 2.5",
    ),
    (
        "SELECT p.no, x.k, x.v FROM pay p, jsonb_each_text(to_jsonb(p)) AS x(k, v) WHERE p.no = 1 ORDER BY x.k",
        "1 | dept | a ; 1 | made | 2026-01-01 ; 1 | no | 1 ; 1 | rate | 1.5 ; 1 | sum | 100 ; 1 | who | ann",
    ),
    (
        r#"SELECT jsonb_path_query_array('[1,2,3]', '$[*] ? (@ > 1)'), '{"a":[1,2]}'::jsonb @> '{"a":[1]}'"#,
        "[2, 3] | t",
    ),
    (
        "SELECT ntile(2) OVER (ORDER BY no), percent_rank() OVER (ORDER BY sum), cume_dist() OVER (ORDER BY sum) FROM pay ORDER BY no",
        "1 | 0.3333333333333333 | 0.42857142857142855 ; 1 | 0.5 | 0.7142857142857143 ; 1 | 0.5 | 0.7142857142857143 ; 1 | 0 | 0.14285714285714285 ; 2 | 1 | 1 ; 2 | 0.8333333333333334 | 0.8571428571428571 ; 2 | 0.16666666666666666 | 0.2857142857142857",
    ),
    (r"SELECT regexp_matches('a1b22', '\d+', 'g')", "{1} ; {22}"),
    (
        "SELECT split_part('a.b.c', '.', 2), left('hello', 2), position('l' in 'hello'), format('%s-%I-%L', 'a', 'B c', 'd''e')",
        r#"b | he | 3 | a-"B c"-'d''e'"#,
    ),
    ("SELECT no FROM pay ORDER BY no FETCH FIRST ROW ONLY", "1"),
    (
        "SELECT dept, count(*) FROM pay GROUP BY ROLLUP (dept) ORDER BY dept NULLS FIRST, 2",
        "NULL | 1 ; NULL | 7 ; a | 3 ; b | 3",
    ),
    (
        "SELECT no FROM pay WHERE dept IS NOT DISTINCT FROM NULL ORDER BY no",
        "6",
    ),
    (
        r#"SELECT who FROM pay ORDER BY who COLLATE "C" DESC LIMIT 2"#,
        "gus ; fay",
    ),
    (
        "SELECT array_to_string(ARRAY[1,NULL,3], ',', '*'), string_to_array('1,2', ',')::int[]",
        "1,*,3 | {1,2}",
    ),
    ("SELECT count(*) FROM pay TABLESAMPLE BERNOULLI (100)", "7"),
    (
        "SELECT * FROM pay NATURAL JOIN (SELECT 1 AS no) q",
        "1 | a | ann | 100 | 2026-01-01 | 1.5",
    ),
    (
        "SELECT no FROM pay WHERE who LIKE ANY (SELECT left(who, 1) || '%' FROM pay WHERE no < 3) ORDER BY no",
        "1 ; 2",
    ),
    (
        "SELECT no FROM pay WHERE NOT who LIKE ANY (ARRAY['a%', NULL]) ORDER BY no",
        "",
    ),
    (
        "SELECT array_sort(ARRAY[[2,1],[1,3]]), array_sort(NULL::int[]), array_reverse('{}'::int[]), array_sort('{b,a}'::text[])",
        "{{1,3},{2,1}} | NULL | {} | {a,b}",
    ),
    (
        "SELECT hashtextextended('abcdefghijkl', -1), hashtext('abcdefghijklm'), hashtext(NULL), hashtextextended(NULL, 1)",
        "-3669402583748189229 | 405849808 | NULL | NULL",
    ),
    ("SELECT string_agg(DISTINCT dept, ',') FROM pay", "a,b"),
    (
        "SELECT string_agg(DISTINCT who, ',') FILTER (WHERE no > 1) FROM pay",
        "bob,cid,dan,eve,fay,gus",
    ),
    (
        "SELECT jsonb_agg(DISTINCT to_jsonb(no)) FROM pay",
        "[1, 2, 3, 4, 5, 6, 7]",
    ),
    (
        "SELECT x + 1 FROM (VALUES ('2026-01-01'::date), ('2026-01-02')) v(x) ORDER BY 1",
        "2026-01-02 ; 2026-01-03",
    ),
    (
        "SELECT x FROM (VALUES (true), ('f')) v(x) ORDER BY x",
        "f ; t",
    ),
    ("SELECT '2' UNION SELECT 1 ORDER BY 1", "1 ; 2"),
    (
        "SELECT greatest('2', 10), least(date '2026-01-01', '2025-01-01')",
        "10 | 2025-01-01",
    ),
    (
        "SELECT 2 BETWEEN '1' AND '10', '2' BETWEEN 1 AND 10",
        "t | t",
    ),
    ("SELECT x = 2.0 FROM (VALUES ('2'), (2.00)) v(x)", "t ; t"),
    (
        "SELECT no FROM pay WHERE no BETWEEN '1' AND '2' ORDER BY no",
        "1 ; 2",
    ),
    (
        "SELECT no FROM pay UNION SELECT '1' ORDER BY 1",
        "1 ; 2 ; 3 ; 4 ; 5 ; 6 ; 7",
    ),
    (
        "SELECT 1 + '1', '3' - 1, '3' * 2.5, 7 / '2', 7 % '2', '2' ^ 3",
        "2 | 2 | 7.5 | 3 | 1 | 8",
    ),
    (
        "SELECT no FROM pay WHERE made IN ('2026-01-01', '2026-01-02') ORDER BY no",
        "1 ; 4",
    ),
    (
        "SELECT (no + 1) IN ('2', '3') FROM pay ORDER BY no LIMIT 2",
        "t ; t",
    ),
    (
        "SELECT to_jsonb(no) = '1', to_jsonb(no) @> '1' FROM pay ORDER BY no LIMIT 1",
        "t | t",
    ),
    (
        "SELECT x IS NULL, x FROM (VALUES (NULL), (NULL)) v(x)",
        "t | NULL ; t | NULL",
    ),
    (
        "SELECT '1' = ANY(ARRAY[1,2]), 1 = ANY(ARRAY['1','2']::int[]), 'a' = ANY('{a,b}'), 3 <> ALL('{1,2}')",
        "t | t | t | t",
    ),
    (
        "SELECT CASE WHEN no = 1 THEN 'a' ELSE 'b' END || 'c' FROM pay ORDER BY no LIMIT 2",
        "ac ; bc",
    ),
    ("SELECT no FROM pay INTERSECT SELECT '1'", "1"),
    (
        "SELECT coalesce(no, 0) / 2, coalesce(sum, 0) / 7, coalesce(rate, 0) FROM pay ORDER BY no LIMIT 3",
        "0 | 14 | 1.5 ; 1 | 28 | 2.5 ; 1 | 28 | 0",
    ),
    (
        "SELECT (CASE WHEN no = 1 THEN date '2026-01-01' END) - '2025-12-31' FROM pay ORDER BY no LIMIT 2",
        "1 ; NULL",
    ),
];

/// Queries that `PostgreSQL` 18 refuses.
const REFUSED: &[&str] = &[
    r"SELECT E'a\tb', 'a' 'b'",
    "SELECT 1/0",
    "SELECT random(1, 10) BETWEEN 1 AND 10",
    r#"SELECT json_value('{"a":[1,2]}', '$.a' ERROR ON ERROR)"#,
    r#"SELECT json_value('{"a":[1,2]}', '$.a[*]' ERROR ON ERROR)"#,
    "SELECT json_value('{}', '$.a' ERROR ON EMPTY)",
    "SELECT json_value('{}', '$.a' ERROR ON EMPTY NULL ON ERROR)",
    r#"SELECT json_value('{"a":1.7}', '$.a' RETURNING int ERROR ON ERROR)"#,
    r#"SELECT json_value('{"a":"x"}', '$.a' RETURNING int ERROR ON ERROR)"#,
    "SELECT json_query('[1,2]', '$[*]' ERROR ON ERROR)",
    r#"SELECT json_query('{"a":"x"}', '$.a' WITH WRAPPER OMIT QUOTES)"#,
    r#"SELECT json_exists('{"a":1}', 'strict $.b' ERROR ON ERROR)"#,
    "SELECT json_exists('not json', '$')",
    r#"SELECT json_exists('{"a":1}', 'lax $.')"#,
    "SELECT json_value('not json', '$.a')",
    "SELECT json_value('not json', '$.a' DEFAULT 'b' ON ERROR)",
    r#"SELECT json_exists('{"a":1}', '$.a' TRUE ON EMPTY)"#,
    r#"SELECT json_value('{"a":1}', '$.a' WITH WRAPPER)"#,
    r#"SELECT * FROM json_table('{"a":1}','strict $[*]' COLUMNS(a int) ERROR ON ERROR) x"#,
    r#"SELECT * FROM json_table('[{"a":1}]','$[*]' COLUMNS(a int NOT NULL)) x"#,
    "SELECT json_value('{}','$x')",
    "SELECT json_value('{}','$x' NULL ON ERROR)",
    "SELECT json_value('1','$' RETURNING int DEFAULT 'abc' ON ERROR)",
    r#"SELECT json_value('"x"','$' RETURNING int DEFAULT 'abc' ON ERROR)"#,
    r#"SELECT json_exists('{"a":1}','$.a' NULL ON ERROR)"#,
    "SELECT json_value('1','$' TRUE ON ERROR)",
    "SELECT json_value('1','$' EMPTY ON ERROR)",
    "SELECT json_value('1','$' NULL ON ERROR NULL ON EMPTY)",
    r#"SELECT json_value('"x"','$' RETURNING int DEFAULT 1/0 ON ERROR)"#,
    r#"SELECT * FROM json_table('[{"a":1}]','$[*]' COLUMNS(a int, a text)) x"#,
    "SELECT 1::text WITH x",
    "SELECT 'abc'::text::bool",
    "SELECT '13/5/2026'::date",
    "SELECT '2026-01-05 24:00:01'::timestamp",
    "SELECT '2026-02-30'::date",
    "SELECT 'Foo 5 2026'::date",
    "SELECT 'Jan 5'::date",
    "SELECT '2026-W01'::date",
    "SELECT 'Monday'::date",
    "SELECT ''::date",
    "SELECT '1day2hours'::interval",
    "SELECT '1 foo'::interval",
    "SELECT '['||to_char(1234.5, 'S9.9EEEE')||']'",
    "SELECT '['||to_char(1234.5, '9.99EEEEMI')||']'",
    "SELECT '['||to_char(-7.25, 'FM9.99EEEE')||']'",
    "SELECT '['||to_char(-7.25, 'MI9.99EEEE')||']'",
    "SELECT '['||to_char(0, 'S9.9EEEE')||']'",
    "SELECT '['||to_char(0, '9.99EEEEMI')||']'",
    "SELECT '['||to_char(0.5, 'FM9.99EEEE')||']'",
    "SELECT '['||to_char(0.5, 'MI9.99EEEE')||']'",
    "SELECT '['||to_char(99.995, 'S9.9EEEE')||']'",
    "SELECT '['||to_char(99.995, '9.99EEEEMI')||']'",
    "SELECT '['||to_char(-0.1, 'FM9.99EEEE')||']'",
    "SELECT '['||to_char(-0.1, 'MI9.99EEEE')||']'",
    "SELECT '['||to_char(123456789, 'S9.9EEEE')||']'",
    "SELECT '['||to_char(123456789, '9.99EEEEMI')||']'",
    "SELECT '['||to_char(0.00012345, 'FM9.99EEEE')||']'",
    "SELECT '['||to_char(0.00012345, 'MI9.99EEEE')||']'",
    "SELECT '['||to_char(1e30, 'S9.9EEEE')||']'",
    "SELECT '['||to_char(1e30, '9.99EEEEMI')||']'",
    "SELECT '['||to_char(12, '99V9.9')||']'",
    "SELECT '['||to_char(12.45, '99V9.9')||']'",
    "SELECT '['||to_char(12.456, '99V9.9')||']'",
    "SELECT '['||to_char(-3.5, '99V9.9')||']'",
    "SELECT '['||to_char(0, '99V9.9')||']'",
    "SELECT to_number('IIII','RN')",
    "SELECT to_number('','RN')",
    "SELECT x FROM (VALUES (1), ('a')) v(x)",
    "SELECT no FROM pay WHERE no IN (SELECT '1') ORDER BY no",
];

#[test]
fn values_of_more_kinds_answer_as_those_of_postgresql() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    asked.agrees(ANSWERS);
}

#[test]
fn they_are_refused_as_postgresql_refuses_them() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    for text in REFUSED {
        let rows = asked.held().sql(text, &BTreeMap::new());
        assert!(rows.is_err(), "{text}: {rows:?}");
    }
}
