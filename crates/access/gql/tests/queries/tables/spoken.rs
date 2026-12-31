//! More of the functions of `PostgreSQL`, and the forms of the standard that make, tell of and
//! look into JSON.

use std::collections::BTreeMap;

use oleaph_gql::{Refused, Unfit};

use super::windows::{PAY, PAYS};
use crate::graph::Failed;
use crate::graph::asked::Asked;

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{a,0}', '9', true)"#,
        r#"{"a": [1, 9, 2]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{a,-1}', '9', true)"#,
        r#"{"a": [1, 2, 9]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{a,-1}', '9')"#,
        r#"{"a": [1, 9, 2]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{a,7}', '9')"#,
        r#"{"a": [1, 2, 9]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{a,-7}', '9')"#,
        r#"{"a": [9, 1, 2]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{b}', '9')"#,
        r#"{"a": [1, 2], "b": 9}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{b,c}', '9')"#,
        r#"{"a": [1, 2]}"#,
    ),
    (
        r#"select jsonb_insert('{"a":[1,2]}', '{}', '9')"#,
        r#"{"a": [1, 2]}"#,
    ),
    (
        r#"select jsonb_strip_nulls('[null,{"a":null,"b":[null,{"c":null}]}]'), jsonb_strip_nulls('null')"#,
        r#"[null, {"b": [null, {}]}] | null"#,
    ),
    (
        "select json_array(1,null,'x'), json_array(1,null null on null), json_array(), json_array(1, null absent on null returning jsonb)",
        r#"[1, "x"] | [1, null] | [] | [1]"#,
    ),
    (
        r#"select '1' is json, '{' is json, null is json, '[1]' is json array, '[1]' is json object, '{}' is json object, '1' is json scalar, '1' is json value, '1' is not json, '{"a":1}'::jsonb is json object, '' is json"#,
        "t | f | NULL | t | f | t | t | t | f | t | f",
    ),
    (
        r#"select '"a"'::text is json scalar, 'null' is json scalar"#,
        "t | t",
    ),
    (
        "select array_fill(7,array[2,2]), array_fill(null::int, array[2]), array_fill(7, array[0]), array_fill(7, '{2}'), array_fill('a'::text, array[2])",
        "{{7,7},{7,7}} | {NULL,NULL} | {} | {7,7} | {a,a}",
    ),
    ("select array_fill(7, array[]::int[])", "{}"),
    (
        "select array_dims(array[[1,2,3],[4,5,6]]), array_ndims(array[[1,2,3],[4,5,6]]), array_dims('{}'::int[]), array_ndims('{}'::int[])",
        "[1:2][1:3] | 2 | NULL | NULL",
    ),
    (
        "select trim_array(array[1,2,3],0), trim_array(array[1,2,3],3), trim_array(array[[1,2],[3,4]],1)",
        "{1,2,3} | {} | {{1,2}}",
    ),
    (
        "select make_time(8,15,23.5), make_time(1,2,3.1234567)",
        "08:15:23.5 | 01:02:03.123457",
    ),
    (
        "select regexp_substr('abcabc','b.',1,2), regexp_substr('abc','(b)(c)',1,1,'',2), regexp_substr('abc','(b)(c)',1,1,'',3), regexp_substr('ABC','b',1,1,'i'), regexp_substr('abc','x'), regexp_substr('abc','b',5), regexp_substr('abc','b',3)",
        "bc | c | NULL | B | NULL | NULL | NULL",
    ),
    (
        "select regexp_instr('abcabc','b.',1,2), regexp_instr('abcabc','b.',1,2,1), regexp_instr('abcabc','b.',1,2,0), regexp_instr('ABC','(b)(c)',1,1,0,'i',2), regexp_instr('abc','(b)(c)',1,1,1,'',1), regexp_instr('abc','x'), regexp_instr('abc','(b)',1,1,0,'',2), regexp_instr('éab','b'), regexp_instr('ab','(x)?b',1,1,0,'',1)",
        "5 | 7 | 5 | 3 | 3 | 0 | 0 | 3 | 0",
    ),
    (
        // The last digit is that of the machine.
        "select round(asinh(1)::numeric, 11), round(acosh(2)::numeric, 11), round(atanh(0.5)::numeric, 11), asinh(0), acosh(1)",
        "0.88137358702 | 1.31695789692 | 0.54930614433 | 0 | 0",
    ),
    ("select atanh(1)", "Infinity"),
    (
        "select trim_scale(1.500), trim_scale(100), trim_scale(0.00), min_scale(1.500), min_scale(100), min_scale(0.0), min_scale(1200.0)",
        "1.5 | 100 | 0 | 1 | 0 | 0 | 0",
    ),
    (
        "select bit_length('é'), bit_length(''), 'abc' ^@ 'ab', 'abc' ^@ 'b', 'a' || 'bc' ^@ 'ab', null ^@ 'a'",
        "16 | 0 | t | f | t | NULL",
    ),
    (
        "select * from regexp_split_to_table('a1b2c','[0-9]') with ordinality",
        "a | 1 ; b | 2 ; c | 3",
    ),
    ("select regexp_split_to_table('aXbxc','x','i')", "a ; b ; c"),
    (
        "select string_to_table('a,b,,c',',','b')",
        "a ; NULL ;  ; c",
    ),
    ("select string_to_table('abc',null)", "a ; b ; c"),
    (
        "select sum(n::int) from string_to_table('1,2,3',',') n",
        "6",
    ),
    (
        "select isfinite(null::date), isfinite(timestamptz '2020-01-01')",
        "NULL | t",
    ),
    ("select any_value(x) from (values (null),(3)) t(x)", "3"),
    (
        "select pg_typeof(1), pg_typeof(1.5), pg_typeof('a'::text), pg_typeof('a'), pg_typeof(null)",
        "integer | numeric | text | unknown | unknown",
    ),
    (
        "select pg_typeof(no), pg_typeof(made), pg_typeof(who), pg_typeof(rate) from pay where no=1",
        "integer | date | text | double precision",
    ),
    (
        "select pg_typeof(count(*)), pg_typeof(sum(no)), pg_typeof(avg(no)), pg_typeof(max(who)), pg_typeof(sum(rate)) from pay",
        "bigint | bigint | numeric | text | double precision",
    ),
    (
        "select pg_typeof(array_agg(no)), pg_typeof(string_agg(who, ',')), pg_typeof(jsonb_agg(no)) from pay",
        "integer[] | text | jsonb",
    ),
    (
        "select pg_typeof(coalesce(no, 1)), pg_typeof(case when no = 1 then 'a' else who end), pg_typeof(array[1,2]), pg_typeof(row_number() over ()) from pay where no=1",
        "integer | text | integer[] | bigint",
    ),
    (
        "select pg_typeof((select 1)), pg_typeof(gen_random_uuid()), pg_typeof(random())",
        "integer | uuid | double precision",
    ),
    (
        "select x, y from rows from (generate_series(1,2), string_to_table('a,b,c', ',')) t(x, y)",
        "1 | a ; 2 | b ; NULL | c",
    ),
    (
        "select x, y, n from rows from (generate_series(1,2), unnest(array['a','b','c'])) with ordinality t(x, y, n)",
        "1 | a | 1 ; 2 | b | 2 ; NULL | c | 3",
    ),
    (
        "select trim_scale(rate::numeric), min_scale(rate::numeric) from pay order by no",
        "1.5 | 1 ; 2.5 | 1 ; NULL | NULL ; 0.5 | 1 ; 4 | 0 ; 8 | 0 ; 16 | 0",
    ),
    (
        "select to_number(sum::text, '999') + 1 from pay order by no",
        "101 ; 201 ; 201 ; 51 ; NULL ; 301 ; 76",
    ),
    (
        "select who, any_value(dept) from pay group by who order by who",
        "ann | a ; bob | a ; cid | a ; dan | b ; eve | b ; fay | NULL ; gus | b",
    ),
    (
        "select dept, regexp_split_to_table(who, 'n') from pay order by no",
        "a | a ; a |  ; a |  ; a | bob ; a | cid ; b | da ; b |  ; b | eve ; NULL | fay ; b | gus",
    ),
    (
        "select no, json_object('who': who, 'dept': dept absent on null)::jsonb from pay order by no",
        r#"1 | {"who": "ann", "dept": "a"} ; 2 | {"who": "bob", "dept": "a"} ; 3 | {"who": "cid", "dept": "a"} ; 4 | {"who": "dan", "dept": "b"} ; 5 | {"who": "eve", "dept": "b"} ; 6 | {"who": "fay"} ; 7 | {"who": "gus", "dept": "b"}"#,
    ),
    (
        "select no, json_array(no, dept, rate)::jsonb from pay order by no",
        r#"1 | [1, "a", 1.5] ; 2 | [2, "a", 2.5] ; 3 | [3, "a"] ; 4 | [4, "b", 0.5] ; 5 | [5, "b", 4] ; 6 | [6, 8] ; 7 | [7, "b", 16]"#,
    ),
    (
        "select no from pay where who ^@ 'a' or who ^@ 'b' order by no",
        "1 ; 2",
    ),
    (
        "select array_fill(no, array[2]) from pay order by no",
        "{1,1} ; {2,2} ; {3,3} ; {4,4} ; {5,5} ; {6,6} ; {7,7}",
    ),
    (
        "select make_time(no, no, no) from pay order by no",
        "01:01:01 ; 02:02:02 ; 03:03:03 ; 04:04:04 ; 05:05:05 ; 06:06:06 ; 07:07:07",
    ),
    (
        "select pg_typeof(rate / 2) from pay where no=1",
        "double precision",
    ),
    ("select pg_typeof(1.5::float8 / 2)", "double precision"),
    (
        "select pg_typeof(extract(year from date '2020-01-01'))",
        "numeric",
    ),
    (
        "select pg_typeof(date_part('year', date '2020-01-01'))",
        "double precision",
    ),
    (
        "select pg_typeof(date_trunc('day', timestamp '2020-01-01'))",
        "timestamp without time zone",
    ),
    (
        "select pg_typeof(sqrt(2)), pg_typeof(round(1.5)), pg_typeof(abs(-1)), pg_typeof(ceil(1.5::float8))",
        "double precision | numeric | integer | double precision",
    ),
    (
        "select pg_typeof(greatest(1,2)), pg_typeof(nullif(1,2)), pg_typeof(-no), pg_typeof(not true) from pay where no=1",
        "integer | integer | integer | boolean",
    ),
    (
        "select pg_typeof((select max(no) from pay)), pg_typeof(exists(select 1))",
        "integer | boolean",
    ),
    (
        "select pg_typeof(substring('abc',1,1)), pg_typeof(position('a' in 'b')), pg_typeof(split_part('a,b',',',1)), pg_typeof(to_char(1,'9'))",
        "text | integer | text | text",
    ),
    (
        "select pg_typeof(array_length(array[1],1)), pg_typeof(array_append(array[1],2)), pg_typeof((array[1,2])[1])",
        "integer | integer[] | integer",
    ),
    (
        "select pg_typeof(x) from (select no + 1 as x from pay where no=1) t",
        "integer",
    ),
    ("select pg_typeof(x) from generate_series(1,1) x", "integer"),
    ("select pg_typeof(x) from unnest(array['a']) x", "text"),
    (
        "select pg_typeof(date '2020-01-02' - date '2020-01-01'), pg_typeof(date '2020-01-02' + 1), pg_typeof(timestamp '2020-01-01' - timestamp '2020-01-01')",
        "integer | date | interval",
    ),
    (
        "select pg_typeof(age(date '2020-01-01', date '2019-01-01')), pg_typeof(md5('a')), pg_typeof(sha256('a'::bytea))",
        "interval | text | bytea",
    ),
    (
        "select json_object('a': 1, 'b' value null)::jsonb, json_object('a': 1, 'b': null absent on null)::jsonb, json_object()",
        r#"{"a": 1, "b": null} | {"a": 1} | {}"#,
    ),
    (
        "select jsonb_object('{a,1,b,NULL}'), jsonb_object('{{a,1},{b,2}}'), jsonb_object('{a,b}','{1,NULL}'), jsonb_object('{}'::text[])",
        r#"{"a": "1", "b": null} | {"a": "1", "b": "2"} | {"a": "1", "b": null} | {}"#,
    ),
    (
        "select array_to_json(array[[1,2],[3,4]])::jsonb, array_to_json(array['a',null])::jsonb",
        r#"[[1, 2], [3, 4]] | ["a", null]"#,
    ),
    (
        "select date '2020-01-01' + time '10:00', time '10:00' + date '2020-01-01', date '2020-01-01' - time '10:00'",
        "2020-01-01 10:00:00 | 2020-01-01 10:00:00 | 2019-12-31 14:00:00",
    ),
    (
        "select date '2020-01-01' + null::time, null::date + time '10:00', timestamp '2020-01-01 05:00' - time '10:00:00.5', time '10:00' + timestamp '2020-01-01 05:00'",
        "NULL | NULL | 2019-12-31 18:59:59.5 | 2020-01-01 15:00:00",
    ),
    (
        "select timestamptz '2020-01-01 05:00+00' + time '10:00', timestamptz '2020-01-01 05:00+00' - time '10:00'",
        "2020-01-01 15:00:00+00 | 2019-12-31 19:00:00+00",
    ),
    (
        "select time '10:00' + interval '1 day', time '10:00' - time '08:00', time '10:00' + interval '15 hours', interval '1 hour' + time '10:00'",
        "10:00:00 | 02:00:00 | 01:00:00 | 11:00:00",
    ),
    (
        "select made + time '10:00', made + make_time(no, 0, 0) from pay order by no",
        "2026-01-01 10:00:00 | 2026-01-01 01:00:00 ; 2026-01-03 10:00:00 | 2026-01-03 02:00:00 ; 2026-01-04 10:00:00 | 2026-01-04 03:00:00 ; 2026-01-02 10:00:00 | 2026-01-02 04:00:00 ; 2026-01-09 10:00:00 | 2026-01-09 05:00:00 ; 2026-02-01 10:00:00 | 2026-02-01 06:00:00 ; NULL | NULL",
    ),
    (
        "select dept, corr(rate,no), regr_count(rate,no), regr_slope(rate, sum) from pay group by dept order by dept",
        "a | 1 | 2 | 0.01 ; b | 0.9932214863338139 | 3 | 0.62 ; NULL | NULL | 1 | NULL",
    ),
    (
        "select dept, corr(rate,no) filter (where no <> 2) from pay group by dept order by dept",
        "a | NULL ; b | 0.9932214863338139 ; NULL | NULL",
    ),
    (
        "select no, regr_count(sum,no) over (order by no), covar_pop(sum,no) over (order by no) from pay order by no",
        "1 | 1 | 0 ; 2 | 2 | 25 ; 3 | 3 | 33.333333333333336 ; 4 | 4 | -18.75 ; 5 | 4 | -18.75 ; 6 | 5 | 76 ; 7 | 6 | 13.194444444444448",
    ),
    (
        "select no, regr_slope(sum,no) over (order by no rows between 2 preceding and current row) from pay order by no",
        "1 | NULL ; 2 | 100 ; 3 | 50 ; 4 | -75 ; 5 | -150 ; 6 | 125 ; 7 | -225",
    ),
    (
        "select no, regr_avgx(rate,no) over (partition by dept) from pay order by no",
        "1 | 1.5 ; 2 | 1.5 ; 3 | 1.5 ; 4 | 5.333333333333333 ; 5 | 5.333333333333333 ; 6 | 6 ; 7 | 5.333333333333333",
    ),
    ("select regr_count(distinct sum, sum) from pay", "5"),
    (
        "select regr_count(1, 2), corr(1, 2), regr_avgx(1,2), regr_r2(1,2) from pay",
        "7 | NULL | 2 | NULL",
    ),
    ("select corr(sum,no) from pay where false", "NULL"),
    ("select regr_count(sum,no) from pay where false", "0"),
    (
        "select corr(rate::numeric, sum::bigint) from pay",
        "0.05328862470648853",
    ),
    (
        "select dept from pay group by dept having regr_count(rate, sum) > 1 order by corr(rate, sum) desc",
        "a ; b",
    ),
    (
        "select grouping(dept), regr_count(rate, sum) from pay group by rollup (dept) order by 1, 2",
        "0 | 1 ; 0 | 2 ; 0 | 2 ; 1 | 5",
    ),
    (
        "select round(corr(p.sum, q.no)::numeric, 10) from pay p join pay q on p.no < q.no",
        "0.1268494616",
    ),
    (
        "select pg_typeof(corr(sum,no)), pg_typeof(regr_count(sum,no)), pg_typeof(date '2020-01-01' + time '10:00'), pg_typeof(any_value(no)) from pay",
        "double precision | bigint | timestamp without time zone | integer",
    ),
    ("select pg_typeof(time '10:00')", "time without time zone"),
    (
        "select pg_typeof(make_time(1,2,3))",
        "time without time zone",
    ),
    ("select time '10:00' - time '00:00'", "10:00:00"),
    (
        "select date '2020-01-01' + (time '10:00' - time '00:00')",
        "2020-01-01 10:00:00",
    ),
    (
        "select date '2020-01-01' + make_time(1,2,3)",
        "2020-01-01 01:02:03",
    ),
    (
        "select pg_typeof(date '2020-01-01' + make_time(1,2,3))",
        "timestamp without time zone",
    ),
    ("select pg_typeof(date '2020-01-01')", "date"),
    ("select count(*) from pay tablesample bernoulli (100)", "7"),
    (
        "select count(*) from pay as p tablesample system (0) where p.no > 0",
        "0",
    ),
    (
        "select p.who, q.no from pay p tablesample bernoulli (100) join pay q tablesample system (100) on q.no = p.no order by 2",
        "ann | 1 ; bob | 2 ; cid | 3 ; dan | 4 ; eve | 5 ; fay | 6 ; gus | 7",
    ),
    (
        "select count(*) between 0 and 7 from pay tablesample bernoulli (50)",
        "t",
    ),
    (
        "select count(*) from pay p where exists (select from pay q tablesample bernoulli (100) where q.no = p.no + 1)",
        "6",
    ),
    (
        r#"SELECT jsonb_path_query('{"a": [1, 2, 3]}', '$.a[*] ? (@ > 1)')"#,
        "2 ; 3",
    ),
    (
        r#"SELECT * FROM jsonb_path_query('{"a": [1, 2, 3]}', '$.a[*] ? (@ > 1)')"#,
        "2 ; 3",
    ),
    (
        r#"SELECT * FROM jsonb_path_query('{"a": [1, 2, 3]}', '$.a[*] ? (@ > $x)', '{"x": 2}') AS q(v)"#,
        "3",
    ),
    (
        "SELECT q::int + 1 FROM jsonb_path_query('[1, 2]', '$[*]') AS q",
        "2 ; 3",
    ),
    (
        "SELECT v, n FROM jsonb_path_query('[1, 2]', '$[*]') WITH ORDINALITY AS q(v, n)",
        "1 | 1 ; 2 | 2",
    ),
    (
        r#"SELECT jsonb_path_query_array('[1, 2, 3]', '$[*] ? (@ >= $lo && @ <= $hi)', '{"lo": 2, "hi": 3}')"#,
        "[2, 3]",
    ),
    (
        r#"SELECT jsonb_path_query_first('{"a": {"b": 7}}', '$.a.b')"#,
        "7",
    ),
    (
        r#"SELECT jsonb_path_query_first('{"a": {"b": 7}}', '$.a.c')"#,
        "NULL",
    ),
    (
        r#"SELECT jsonb_path_query_first('{"a": {"b": 7}}', '$.a.b')::int + 1"#,
        "8",
    ),
    (
        r#"SELECT jsonb_path_exists('{"a": 1}', 'strict $.b', '{}', true)"#,
        "NULL",
    ),
    (
        r#"SELECT jsonb_path_exists('{"a": 1}', 'strict $.b', silent => true)"#,
        "NULL",
    ),
    (r#"SELECT jsonb_path_match('{"a": 1}', '$.a == 1')"#, "t"),
    (
        r#"SELECT '{"a": 1}'::jsonb @? '$.a', '{"a": 1}'::jsonb @? '$.b', '{"a": 1}'::jsonb @? 'strict $.b'"#,
        "t | f | NULL",
    ),
    (
        r#"SELECT '{"a": 1}'::jsonb @@ '$.a > 0', '{"a": 1}'::jsonb @@ '$.a'"#,
        "t | NULL",
    ),
    (r#"SELECT '{"a": 1}'::jsonb @? '$.a'::jsonpath"#, "t"),
    (
        "SELECT p.who, jsonb_path_query_first(to_jsonb(p), '$.who') FROM pay p ORDER BY p.who, 2",
        r#"ann | "ann" ; bob | "bob" ; cid | "cid" ; dan | "dan" ; eve | "eve" ; fay | "fay" ; gus | "gus""#,
    ),
    (
        "SELECT p.who, q FROM pay p, jsonb_path_query(to_jsonb(p), '$.keyvalue().key') AS q ORDER BY 1, 2",
        r#"ann | "dept" ; ann | "made" ; ann | "no" ; ann | "rate" ; ann | "sum" ; ann | "who" ; bob | "dept" ; bob | "made" ; bob | "no" ; bob | "rate" ; bob | "sum" ; bob | "who" ; cid | "dept" ; cid | "made" ; cid | "no" ; cid | "rate" ; cid | "sum" ; cid | "who" ; dan | "dept" ; dan | "made" ; dan | "no" ; dan | "rate" ; dan | "sum" ; dan | "who" ; eve | "dept" ; eve | "made" ; eve | "no" ; eve | "rate" ; eve | "sum" ; eve | "who" ; fay | "dept" ; fay | "made" ; fay | "no" ; fay | "rate" ; fay | "sum" ; fay | "who" ; gus | "dept" ; gus | "made" ; gus | "no" ; gus | "rate" ; gus | "sum" ; gus | "who""#,
    ),
    (
        r#"SELECT count(*) FROM pay p WHERE to_jsonb(p) @@ '$.who starts with "a"'"#,
        "1",
    ),
    (
        r#"SELECT count(*) FROM pay p WHERE to_jsonb(p) @? '$.who ? (@ like_regex "^A" flag "i")'"#,
        "1",
    ),
    (
        "SELECT CASE WHEN '[1]'::jsonb @? '$[0]' THEN 'yes' END",
        "yes",
    ),
    ("SELECT jsonb_path_query_array('[1, 2]', NULL)", "NULL"),
    (
        "SELECT array_agg(v) FROM jsonb_path_query('[3, 1]', '$[*]') AS v",
        "{3,1}",
    ),
    (
        "select round(corr(sum,no)::numeric, 10), round(regr_sxx(sum,no)::numeric, 10), round(regr_syy(sum,no)::numeric, 9), round(regr_sxy(sum,no)::numeric, 10) from pay",
        "0.0716308236 | 26.8333333333 | 45520.833333333 | 79.1666666667",
    ),
];

/// Queries that `PostgreSQL` 16 refuses.
const REFUSED: &[&str] = &[
    r#"select jsonb_insert('{"a":[1,2]}', '{a}', '9')"#,
    "select json_object('{a,1,b}')",
    "select json_object('{NULL,1}')",
    "select json_object('{a,b}','{1}')",
    "select json_object('{{a,1,2}}')",
    "select json_object(key 'a' value 1)",
    "select 5 is json",
    "select array_fill(7, array[-1])",
    "select array_fill(7, array[null::int])",
    "select trim_array(array[1,2,3],4)",
    "select trim_array(array[1,2,3],-1)",
    "select make_time(8,60,1)",
    "select make_time(8,1,61)",
    "select regexp_substr('abc','b',0)",
    "select regexp_substr('abc','b',1,0)",
    "select regexp_substr('abc','b',1,1,'g')",
    "select regexp_substr('abc','b',1,1,'',-1)",
    "select regexp_instr('abc','b',1,1,2)",
    "select acosh(0.5)",
    "select atanh(2)",
    "select time '10:00' - date '2020-01-01'",
    r#"SELECT jsonb_path_exists('{"a": 1}', 'strict $.b')"#,
    r#"SELECT jsonb_path_match('{"a": 1}', '$.a')"#,
    "SELECT jsonb_path_query('[1]', '$[')",
];

#[test]
fn more_functions_answer_as_those_of_postgresql() {
    let mut asked = Asked::default();
    asked.does(PAY);
    asked.changes(PAYS);
    asked.agrees(ANSWERS);
}

#[test]
fn a_function_is_refused_as_postgresql_refuses_it() {
    let asked = Asked::default();
    for text in REFUSED {
        let rows = asked.held().sql(text, &BTreeMap::new());
        assert!(rows.is_err(), "{text}: {rows:?}");
    }
}

#[test]
fn what_is_of_a_full_text_search_is_refused() {
    let asked = Asked::default();
    for text in [
        "SELECT to_tsvector('a b')",
        "SELECT to_tsquery('a')",
        "SELECT 'a'::tsvector",
        "SELECT 'a'::tsquery",
        "SELECT ts_lexize('simple', 'a')",
        "SELECT 'a b' @@ 'a'",
        "SELECT ts_headline('a b', to_tsquery('a'))",
    ] {
        let rows = asked.held().sql(text, &BTreeMap::new());
        let is_refused = matches!(
            rows,
            Err(Failed::Unfit(Unfit::Refused(Refused::Unsupported(_))))
        );
        assert!(is_refused, "{text}: {rows:?}");
    }
}

#[test]
fn a_domain_is_refused_by_its_name() {
    let mut asked = Asked::default();
    let made = asked.held_mut();
    let error = made.define("CREATE DOMAIN age AS int").unwrap_err();
    assert_eq!(asked.told(&error), "a domain is not supported yet");
}
