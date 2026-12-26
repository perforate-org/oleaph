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
    (
        "date_trunc('month', timestamp '2026-08-17 13:45:56')",
        "2026-08-01 00:00:00",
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
