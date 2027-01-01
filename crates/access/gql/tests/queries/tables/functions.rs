//! The functions of `PostgreSQL` that SQL has, and the texts it makes of values.

use std::collections::BTreeMap;

use leaph_gql::spelling;
use oleaph_gql::Value;

use super::{found, towns};

/// Expressions, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    ("round(2.5)", "3"),
    ("round(1.255, 2)", "1.26"),
    ("round(-1.5::float8)", "-2"),
    ("trunc(-1.29, 1)", "-1.2"),
    ("sign(-2.5)", "-1"),
    ("power(2, 10)", "1024"),
    ("sqrt(2::float8)", "1.4142135623730951"),
    ("greatest(1, 3, null)", "3"),
    ("least('b', 'a')", "a"),
    ("concat('a', null, 1, true)", "a1t"),
    ("concat_ws('-', 'a', null, 'b')", "a-b"),
    ("left('banana', 2)", "ba"),
    ("left('banana', -2)", "bana"),
    ("right('banana', 2)", "na"),
    ("substring('banana' from 2 for 3)", "ana"),
    ("substring('banana', 3)", "nana"),
    ("position('nan' in 'banana')", "3"),
    ("strpos('banana', 'x')", "0"),
    ("replace('banana', 'an', 'AN')", "bANANa"),
    ("translate('12345', '143', 'ax')", "a2x5"),
    (
        r"regexp_replace('foobarbaz', 'b(..)', 'X\1Y', 'g')",
        "fooXarYXazY",
    ),
    ("starts_with('banana', 'ba')", "t"),
    ("split_part('a,b,c', ',', 2)", "b"),
    ("split_part('a,b,c', ',', -1)", "c"),
    ("string_to_array('a,b', ',')", "{a,b}"),
    ("repeat('ab', 3)", "ababab"),
    ("reverse('abc')", "cba"),
    ("lpad('7', 3, '0')", "007"),
    ("rpad('ab', 5, 'xy')", "abxyx"),
    ("initcap('hello wORLD')", "Hello World"),
    ("ascii('a')", "97"),
    ("chr(233)", "é"),
    ("btrim('xxaxx', 'x')", "a"),
    (r"btrim('\x00010200'::bytea, '\x00'::bytea)", r"\x0102"),
    (r"ltrim('\x00010200'::bytea, '\x00'::bytea)", r"\x010200"),
    (r"rtrim('\x00010200'::bytea, '\x00'::bytea)", r"\x000102"),
    (r"btrim('\x0000'::bytea, '\x00'::bytea)", r"\x"),
    (
        "date_trunc('month', timestamp '2026-08-17 13:45:56')",
        "2026-08-01 00:00:00",
    ),
    (
        "(timestamptz '2024-07-01 12:00:00+00' at time zone 'Asia/Tokyo')::text",
        "2024-07-01 21:00:00",
    ),
    (
        "(timestamp '2024-07-01 12:00:00' at time zone 'america/new_york')::text",
        "2024-07-01 16:00:00+00",
    ),
    (
        "(timestamp '2024-03-10 02:30:00' at time zone 'America/New_York')::text",
        "2024-03-10 07:30:00+00",
    ),
    (
        "(timestamp '2024-11-03 01:30:00' at time zone 'America/New_York')::text",
        "2024-11-03 06:30:00+00",
    ),
    (
        "('2024-07-01 12:00:00' at time zone 'PST')::text",
        "2024-07-01 04:00:00",
    ),
    (
        "(date '2024-07-01' at time zone '<+09>-9')::text",
        "2024-07-01 09:00:00",
    ),
    (
        "(time '12:00' at time zone 'Asia/Tokyo')::text",
        "21:00:00+09",
    ),
    (
        "(timestamptz '2024-07-01 12:00:00+00' at time zone interval '5 hours 30 minutes')::text",
        "2024-07-01 17:30:00",
    ),
    (
        "timezone('MSK', timestamptz '2012-07-01 00:00:00+00')::text",
        "2012-07-01 04:00:00",
    ),
    (
        "date_trunc('day', timestamptz '2024-07-01 20:00:00+00', 'Asia/Tokyo')::text",
        "2024-07-01 15:00:00+00",
    ),
    (
        "extract(hour from timestamptz '2024-07-01 20:00:00+00' at time zone 'Asia/Tokyo')",
        "5",
    ),
    ("date_part('isodow', date '2026-08-17')", "1"),
    ("extract(quarter from date '2026-08-17')", "3"),
    ("extract(epoch from interval '1 day 01:00')", "90000"),
    (
        "(timestamp '2026-08-17 13:45')::text",
        "2026-08-17 13:45:00",
    ),
    ("(1.5::numeric(5,2) * 2)::text", "3.00"),
    ("interval '1 day 2 hours' || ''", "1 day 02:00:00"),
    ("true || ''", "true"),
    ("array['a b', null, 'c']::text", "{\"a b\",NULL,c}"),
    ("array_to_string(array[true, false], ',')", "t,f"),
    ("('{1' || ',2}')::int[]", "{1,2}"),
    ("('1 day' || ' 02:00')::interval::text", "1 day 02:00:00"),
    ("1e20::float8::text", "1e+20"),
    ("1e6::real::text", "1e+06"),
    (
        "to_char(interval '-1 day -02:03','DD HH24:MI')",
        "-1 -02:-03",
    ),
    ("to_char(interval '15 months','YYYY MM Q')", "0001 03 1"),
    ("to_char(time '10:11:12','HH24:MI')", "10:11"),
    ("to_char(1234.5::float8,'9G999D99')", " 1,234.50"),
    ("to_char(-5,'9MI')", "5-"),
    ("to_date('20260102','YYYYMMDD')", "2026-01-02"),
    ("to_date('2026/1/2','YYYY-MM-DD')", "2026-01-02"),
    ("to_date('26-1-2','YY-MM-DD')", "2026-01-02"),
    ("to_date('75-1-2','YY-MM-DD')", "1975-01-02"),
    ("to_date(' 2026 - 02','YYYY-MM')", "2026-02-01"),
    ("to_date('2026-045','YYYY-DDD')", "2026-02-14"),
    ("to_date('Jan 5, 2026','Mon DD, YYYY')", "2026-01-05"),
    ("to_date('january 5 2026','Month DD YYYY')", "2026-01-05"),
    ("to_date('5','DD')", "0001-01-05 BC"),
    ("to_date('2026','YYYY-MM-DD')", "2026-01-01"),
    (r#"to_date('2026-W05-3','IYYY-"W"IW-ID')"#, "2026-01-28"),
    ("to_date('','YYYY')", "0001-01-01 BC"),
    ("to_date('2nd Jan 2026','DDTH Mon YYYY')", "2026-01-02"),
    ("to_date('02 Jan 2026 rest','DD Mon YYYY')", "2026-01-02"),
    (
        "to_date('Friday 02 01 2026','Day DD MM YYYY')",
        "2026-01-02",
    ),
    ("to_date('44 BC','YYYY BC')", "0044-01-01 BC"),
    (
        "to_timestamp('2026-01-02 12:04 am','YYYY-MM-DD HH12:MI am')",
        "2026-01-02 00:04:00+00",
    ),
    (
        "to_timestamp('2026-01-02 10:11:12.25','YYYY-MM-DD HH24:MI:SS.MS')",
        "2026-01-02 10:11:12.25+00",
    ),
    (
        "to_timestamp('2026-01-02 10:11:12.25','YYYY-MM-DD HH24:MI:SS.US')",
        "2026-01-02 10:11:12.25+00",
    ),
    (
        "to_timestamp('2026-01-02 23:04:05+05','YYYY-MM-DD HH24:MI:SSTZH')",
        "2026-01-02 18:04:05+00",
    ),
    (
        "to_timestamp('20260102101112','YYYYMMDDHH24MISS')",
        "2026-01-02 10:11:12+00",
    ),
    ("to_timestamp(1284352323.5)", "2010-09-13 04:32:03.5+00"),
    ("to_timestamp(0)", "1970-01-01 00:00:00+00"),
    ("to_timestamp(-1.5)", "1969-12-31 23:59:58.5+00"),
    ("make_date(2026,2,28)", "2026-02-28"),
    ("make_date(-44,3,15)", "0044-03-15 BC"),
    (
        "make_timestamp(2026,2,28,8,15,23.5)",
        "2026-02-28 08:15:23.5",
    ),
    (
        "age(timestamp '2026-03-31', timestamp '2026-02-28')",
        "1 mon 3 days",
    ),
    (
        "age(timestamp '2026-02-28', timestamp '2026-03-31')",
        "-1 mons -3 days",
    ),
    (
        "age(timestamp '2024-05-10 01:00', timestamp '2023-07-15 02:30')",
        "9 mons 25 days 22:30:00",
    ),
    (
        "format('%s-%I-%L-%%-%2$s-%-5s|%5s|','a b','C d','it''s',null,1)",
        r#"a b-"C d"-'it''s'-%-C d-it's |     |"#,
    ),
    ("format('%s %L',null,null)", " NULL"),
    ("format('%*s|',5,'x')", "    x|"),
    ("format('%-*s|',5,'x')", "x    |"),
    ("format('%s',true)", "t"),
    (r"quote_literal('a''b\c')", r"E'a''b\\c'"),
    ("quote_literal(12)", "'12'"),
    ("quote_nullable(null)", "NULL"),
    ("quote_nullable('x')", "'x'"),
    ("md5('hello')", "5d41402abc4b2a76b9719d911017c592"),
    ("md5('')", "d41d8cd98f00b204e9800998ecf8427e"),
    ("to_hex(255)", "ff"),
    ("to_hex(-1)", "ffffffff"),
    ("to_hex(4294967296)", "100000000"),
    ("overlay('abcdef' placing 'X' from 3)", "abXdef"),
    ("overlay('abcdef' placing 'XYZ' from 3 for 1)", "abXYZdef"),
    ("overlay('abcdef','X',3)", "abXdef"),
    ("regexp_match('foobar','(o)(.)')", "{o,o}"),
    ("regexp_match('foo','o')", "{o}"),
    ("regexp_match('fooBAR','b(a)','i')", "{A}"),
    (r"regexp_split_to_array('a1b2c','\d')", "{a,b,c}"),
    ("regexp_split_to_array('abc','')", "{a,b,c}"),
    (
        r"regexp_split_to_array('hello  world','\s+')",
        "{hello,world}",
    ),
    ("array[1,2]||3", "{1,2,3}"),
    ("0||array[1,2]", "{0,1,2}"),
    ("array[1,2]||array[3]", "{1,2,3}"),
    ("array['a','b']||'{c}'", "{a,b,c}"),
    ("array[1]||null", "{1}"),
    ("array_append(array[1,2],3)", "{1,2,3}"),
    ("array_append(array['x'],'y')", "{x,y}"),
    ("array_prepend(0,array[1,2])", "{0,1,2}"),
    ("array_cat(array[1,2],'{3,4}')", "{1,2,3,4}"),
    ("array_remove(array[1,2,1],1)", "{2}"),
    ("array_remove(array['a','b'],'a')", "{b}"),
    ("array_replace(array[1,2,1],1,5)", "{5,2,5}"),
    ("array_position(array['a','b','c'],'b')", "2"),
    ("array_positions(array[1,2,1],1)", "{1,3}"),
    ("cardinality(array[1,2,3])", "3"),
    ("cardinality(array[]::int[])", "0"),
    ("date '0044-03-15 BC'", "0044-03-15 BC"),
    (
        "timestamptz '0044-03-15 10:00+00 BC'",
        "0044-03-15 10:00:00+00 BC",
    ),
    ("array[1,2]", "{1,2}"),
    ("array[1,5000000000]", "{1,5000000000}"),
    ("to_hex(-1::bigint)", "ffffffffffffffff"),
    (
        "to_char(interval '-1 year -2 months -3 days -04:05:06.789','YYYY|YYY|MM|DD|HH24|HH12|MI|SS|MS|SSSS|Q')",
        "-0001|-001|-02|-3|-04|-04|-05|-06|-789|-14706|0",
    ),
];

#[test]
fn functions_answer_as_those_of_postgresql() {
    let held = towns();
    let mut wrong = Vec::new();
    for (expression, wanted) in ANSWERS {
        let text = format!("SELECT {expression}");
        let found = match held.sql(&text, &BTreeMap::new()) {
            Ok([answer, _]) => {
                let value = answer.rows().first().and_then(|row| row.first());
                value.and_then(spelling::write).unwrap_or_default()
            }
            Err(failed) => failed.to_string(),
        };
        if found != *wanted {
            wrong.push(format!("{expression}\n  wanted {wanted}\n  found  {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn functions_are_of_each_row_and_group() {
    let held = towns();
    for (text, wanted) in [
        (
            "SELECT upper(left(name, 2)) FROM person WHERE starts_with(name, 'A')",
            "AD",
        ),
        (
            "SELECT length(name), string_agg(lpad(name, 4, '*'), '' ORDER BY name) \
             FROM person GROUP BY length(name)",
            "3, *Ada*Bob*Cyd",
        ),
        (
            "SELECT name FROM person ORDER BY greatest(coalesce(age, 99), 30), name",
            "Bob; Ada; Cyd",
        ),
        (
            "SELECT concat(name, age) FROM person ORDER BY 1",
            "Ada31; Bob25; Cyd",
        ),
        (
            "SELECT format('%s is %s', name, to_char(age, 'FM000')) FROM person \
             WHERE age IS NOT NULL ORDER BY name",
            "Ada is 031; Bob is 025",
        ),
        (
            "SELECT array_to_string(array_agg(name ORDER BY name) || 'x'::text, '') FROM person",
            "AdaBobCydx",
        ),
    ] {
        assert_eq!(found(&held, text), wanted, "{text}");
    }
}

#[test]
fn a_function_is_refused_what_it_has_no_answer_to() {
    let held = towns();
    for expression in [
        "sqrt(-1)",
        "chr(0)",
        "split_part('a', ',', 0)",
        "substring('a', 1, -1)",
        "to_date('2026-13-01', 'YYYY-MM-DD')",
        "to_char(1, 'RN9')",
        "make_date(2026, 2, 30)",
        "format('%s')",
    ] {
        let asked = held.sql(&format!("SELECT {expression}"), &BTreeMap::new());
        let refused = asked.map(|[answer, _]| {
            answer
                .rows()
                .iter()
                .flatten()
                .any(|value| *value != Value::Null)
        });
        assert!(refused.is_err(), "{expression}: {refused:?}");
    }
}
