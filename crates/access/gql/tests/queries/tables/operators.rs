//! The operators and functions of `PostgreSQL` as whole queries ask them.

use super::people;

/// Queries, and what `PostgreSQL` 16 answers to each.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT id FROM person WHERE age IS DISTINCT FROM 30 ORDER BY id",
        "2 ; 3 ; 4",
    ),
    (
        "SELECT id FROM person WHERE age IS NOT DISTINCT FROM NULL",
        "3",
    ),
    (
        "SELECT id FROM person WHERE city IS NOT DISTINCT FROM 'oslo'",
        "1",
    ),
    (
        "SELECT 1 IS DISTINCT FROM NULL, NULL IS DISTINCT FROM NULL, 1 IS NOT DISTINCT FROM 1, NOT 1 IS DISTINCT FROM 2",
        "t | f | t | f",
    ),
    (
        "SELECT (1, NULL::int) IS DISTINCT FROM (1, NULL::int), (1, 2) IS DISTINCT FROM (1, 3)",
        "f | t",
    ),
    (
        "SELECT id FROM person WHERE (age, id) > (25, 1) ORDER BY id",
        "1 ; 2 ; 4",
    ),
    (
        "SELECT id FROM person WHERE (city, age) >= ('oslo', 30) ORDER BY id",
        "1 ; 2 ; 3",
    ),
    (
        "SELECT id FROM person WHERE (city, age) < ('pisa', 30) ORDER BY id",
        "1",
    ),
    (
        "SELECT (1, 2, 3) < (1, 2, 4), (1, 2, 3) <= (1, 2, 3), (1, 2, 3) < (1, 2, 3), (2, 0) > (1, 9), (1, NULL::int) < (2, 1), (1, NULL::int) < (1, 1), (1, 2) >= (1, 3)",
        "t | t | f | t | t | NULL | f",
    ),
    (
        "SELECT (1, NULL::int) = (2, 1), (1, NULL::int) = (1, 1), (1, NULL::int) <> (2, 1), (1, 2) <> (1, 2), ROW(1, 2) = ROW(1, 2)",
        "f | NULL | t | f | t",
    ),
    (
        "SELECT id FROM person WHERE (id, name) IN ((1, 'ann'), (2, 'x'), (3, 'cid')) ORDER BY id",
        "1 ; 3",
    ),
    (
        "SELECT id FROM person WHERE (id, name) NOT IN ((1, 'ann'), (2, 'x')) ORDER BY id",
        "2 ; 3 ; 4",
    ),
    (
        "SELECT id FROM person WHERE (city, name) NOT IN (('oslo', 'ann'), ('rome', 'x')) ORDER BY id",
        "2 ; 3 ; 4",
    ),
    (
        "SELECT id FROM person ORDER BY age DESC NULLS LAST, id OFFSET 1 ROWS FETCH FIRST 2 ROWS ONLY",
        "1 ; 4",
    ),
    ("SELECT id FROM person ORDER BY id FETCH NEXT ROW ONLY", "1"),
    ("SELECT id FROM person WHERE id = 1 FOR UPDATE", "1"),
    (
        "SELECT id FROM person ORDER BY id FOR UPDATE OF person SKIP LOCKED LIMIT 1",
        "1",
    ),
    (
        "SELECT id FROM person ORDER BY id LIMIT 1 FOR NO KEY UPDATE NOWAIT",
        "1",
    ),
    (
        "TABLE city ORDER BY id",
        "10 | oslo | 7 ; 20 | rome | NULL ; 30 | bern | 1",
    ),
    (
        "TABLE city UNION ALL SELECT id, name, age FROM person WHERE id = 1 ORDER BY 1",
        "1 | ann | 30 ; 10 | oslo | 7 ; 20 | rome | NULL ; 30 | bern | 1",
    ),
    (
        "SELECT id FROM person WHERE age > ANY (SELECT age FROM person WHERE id < 3) ORDER BY id",
        "2",
    ),
    (
        "SELECT id, age > ANY (SELECT age FROM person) FROM person ORDER BY id",
        "1 | t ; 2 | t ; 3 | NULL ; 4 | NULL",
    ),
    (
        "SELECT id, age >= ALL (SELECT age FROM person WHERE age IS NOT NULL) FROM person ORDER BY id",
        "1 | f ; 2 | t ; 3 | NULL ; 4 | f",
    ),
    (
        "SELECT id, age >= ALL (SELECT age FROM person) FROM person ORDER BY id",
        "1 | f ; 2 | NULL ; 3 | NULL ; 4 | f",
    ),
    (
        "SELECT id, age < ALL (SELECT age FROM person WHERE id > 9) FROM person ORDER BY id",
        "1 | t ; 2 | t ; 3 | t ; 4 | t",
    ),
    (
        "SELECT id, age <> ANY (SELECT 30) FROM person ORDER BY id",
        "1 | f ; 2 | t ; 3 | NULL ; 4 | t",
    ),
    (
        "SELECT id, age = ALL (SELECT 30) FROM person ORDER BY id",
        "1 | t ; 2 | f ; 3 | NULL ; 4 | f",
    ),
    (
        "SELECT id, age NOT IN (SELECT size FROM city) FROM person ORDER BY id",
        "1 | NULL ; 2 | NULL ; 3 | NULL ; 4 | NULL",
    ),
    (
        "SELECT id FROM person WHERE (id, city) IN (SELECT 1, 'oslo' UNION SELECT 2, 'rome') ORDER BY id",
        "1 ; 2",
    ),
    (
        "SELECT id FROM person p WHERE (p.city, 7) IN (SELECT name, size FROM city) ORDER BY id",
        "1",
    ),
    (
        "SELECT id, (city, 7) IN (SELECT name, size FROM city) FROM person ORDER BY id",
        "1 | t ; 2 | NULL ; 3 | f ; 4 | NULL",
    ),
    (
        "SELECT id, (city, id) NOT IN (SELECT name, size FROM city) FROM person ORDER BY id",
        "1 | t ; 2 | NULL ; 3 | t ; 4 | NULL",
    ),
    (
        "SELECT city, max(age) FROM person GROUP BY city HAVING max(age) > (SELECT avg(age) FROM person) ORDER BY 1",
        "rome | 41",
    ),
    (
        "SELECT city FROM person GROUP BY city HAVING EXISTS (SELECT 1 FROM city WHERE city.name = person.city) ORDER BY 1",
        "oslo ; rome",
    ),
    (
        "SELECT city FROM person GROUP BY city HAVING count(*) IN (SELECT 1) ORDER BY 1",
        "oslo ; pisa ; rome ; NULL",
    ),
    (
        "SELECT count(*) FROM person HAVING count(*) > (SELECT count(*) FROM city)",
        "4",
    ),
    (
        "SELECT count(*) FROM person WHERE id > 9 HAVING count(*) = (SELECT 0)",
        "0",
    ),
    (
        "SELECT id FROM person ORDER BY (SELECT count(*) FROM lives WHERE src = person.id) DESC, id",
        "1 ; 2 ; 4 ; 3",
    ),
    (
        "SELECT city, count(*) FROM person GROUP BY city ORDER BY (SELECT size FROM city WHERE name = person.city) NULLS FIRST, city",
        "pisa | 1 ; rome | 1 ; NULL | 1 ; oslo | 1",
    ),
    (
        "SELECT city, (SELECT size FROM city c WHERE c.name = p.city) FROM person p GROUP BY city ORDER BY 1",
        "oslo | 7 ; pisa | NULL ; rome | NULL ; NULL | NULL",
    ),
    (
        "SELECT count(*), (SELECT max(size) FROM city) FROM person WHERE id > 9",
        "0 | 7",
    ),
    (
        "SELECT count(*) + (SELECT 1), sum((SELECT count(*) FROM lives WHERE src = p.id)) FROM person p",
        "5 | 4",
    ),
    (
        "SELECT (SELECT size FROM city c WHERE c.name = p.city) AS s, count(*) FROM person p GROUP BY s ORDER BY 1",
        "7 | 1 ; NULL | 3",
    ),
    (
        "SELECT (SELECT size FROM city c WHERE c.name = p.city), count(*) FROM person p GROUP BY 1 ORDER BY 1",
        "7 | 1 ; NULL | 3",
    ),
    (
        "SELECT city, sum(count(*)) OVER (ORDER BY city), (SELECT size FROM city c WHERE c.name = p.city) FROM person p GROUP BY city ORDER BY 1",
        "oslo | 1 | 7 ; pisa | 2 | NULL ; rome | 3 | NULL ; NULL | 4 | NULL",
    ),
    (
        "SELECT count(*) FILTER (WHERE city IN (SELECT name FROM city)) FROM person",
        "2",
    ),
    (
        "SELECT count(DISTINCT (city, age)), count((city, age)) FROM person",
        "4 | 4",
    ),
    (
        "SELECT city, max(age) FROM person GROUP BY city HAVING (city, max(age)) > ('oslo', 1) ORDER BY 1",
        "oslo | 30 ; pisa | NULL ; rome | 41",
    ),
    (
        "SELECT city FROM person GROUP BY city HAVING count(*) > 0 AND max(age) = ANY (SELECT size + 23 FROM city) ORDER BY 1",
        "oslo",
    ),
    (
        "SELECT name, max(age) FROM person GROUP BY name HAVING (SELECT count(*) FROM lives l JOIN person q ON q.id = l.src WHERE q.name = person.name) > 1",
        "ann | 30",
    ),
    (
        "SELECT DISTINCT ON (city) city, id FROM person ORDER BY city, (SELECT count(*) FROM lives WHERE src = person.id) DESC, id",
        "oslo | 1 ; pisa | 3 ; rome | 2 ; NULL | 4",
    ),
    (
        "SELECT p.id, c.id FROM person p JOIN city c ON (p.city, 7) = (c.name, c.size)",
        "1 | 10",
    ),
    (
        "SELECT city, max(age) = ANY (SELECT size + 23 FROM city), count(*) IN (SELECT 1) FROM person GROUP BY city ORDER BY 1",
        "oslo | t | t ; pisa | NULL | t ; rome | NULL | t ; NULL | NULL | t",
    ),
    (
        "SELECT lower(city) FROM person GROUP BY lower(city) HAVING lower(city) IN (SELECT name FROM city) ORDER BY 1",
        "oslo ; rome",
    ),
    ("SELECT 2 ^ 3 ^ 2", "64"),
    ("SELECT -2 ^ 2", "4"),
    ("SELECT 2 * 3 ^ 2", "18"),
    ("SELECT 2 ^ 0.5::float8", "1.4142135623730951"),
    ("SELECT ~ 1 + 2", "-4"),
    ("SELECT 2 * ~1 + 3", "-10"),
    ("SELECT @ -5 + 3", "2"),
    ("SELECT @ (-2.5)", "2.5"),
    ("SELECT |/ 16.0::float8", "4"),
    ("SELECT 1 << 2 + 1", "8"),
    ("SELECT 5 & 3 # 1", "0"),
    ("SELECT 5 | 2", "7"),
    ("SELECT 1 << 31", "-2147483648"),
    ("SELECT 1::bigint << 31", "2147483648"),
    ("SELECT 1 << 33", "2"),
    ("SELECT -16 >> 2", "-4"),
    ("SELECT (5::smallint # 3::smallint)", "6"),
    ("SELECT ~ 5::bigint", "-6"),
    ("SELECT 'abc' ~ 'b'", "t"),
    ("SELECT 'abc' !~ 'b'", "f"),
    ("SELECT $$it's$$", "it's"),
    ("SELECT $tag$a $$ b$tag$ || 'x'", "a $$ bx"),
    ("SELECT ARRAY[1,2] && ARRAY[2,3]", "t"),
    ("SELECT ARRAY[1,2] && '{4,5}'", "f"),
    ("SELECT '{1}' && ARRAY[1,2]", "t"),
    ("SELECT ARRAY[1,2] @> ARRAY[2]", "t"),
    ("SELECT ARRAY[1,2] @> '{3}'", "f"),
    ("SELECT ARRAY[1] <@ ARRAY[1,2]", "t"),
    (r#"SELECT '{"a":1,"b":2}'::jsonb @> '{"a":1}'"#, "t"),
    ("SELECT (ARRAY[1,2,3,4])[2:3]", "{2,3}"),
    ("SELECT (ARRAY[1,2,3,4])[:2]", "{1,2}"),
    ("SELECT (ARRAY[1,2,3,4])[3:]", "{3,4}"),
    ("SELECT (ARRAY[1,2,3,4])[:]", "{1,2,3,4}"),
    ("SELECT (ARRAY[1,2,3,4])[4:2]", "{}"),
    ("SELECT (ARRAY['a','b','c'])[2:3]", "{b,c}"),
    ("SELECT array_length((ARRAY[1,2,3,4])[2:3], 1)", "2"),
    ("SELECT 'abc' SIMILAR TO 'a%'", "t"),
    ("SELECT 'abc' NOT SIMILAR TO 'a%'", "f"),
    ("SELECT 'abc' SIMILAR TO '(a|b)(b|c)+'", "t"),
    ("SELECT 'a%c' SIMILAR TO 'a!%c' ESCAPE '!'", "t"),
    ("SELECT NOT 'abc' SIMILAR TO 'b%'", "t"),
    ("SELECT 5 BETWEEN SYMMETRIC 10 AND 1", "t"),
    ("SELECT 5 NOT BETWEEN SYMMETRIC 10 AND 1", "f"),
    ("SELECT 5 BETWEEN ASYMMETRIC 1 AND 10", "t"),
    ("SELECT 11 BETWEEN SYMMETRIC 10 AND 1", "f"),
    ("SELECT NULL::int BETWEEN SYMMETRIC 10 AND 1", "NULL"),
    ("SELECT (1 + 1) BETWEEN SYMMETRIC 3 AND 1 AND true", "t"),
    (
        "SELECT (DATE '2020-01-01', DATE '2020-02-01') OVERLAPS (DATE '2020-01-15', DATE '2020-03-01')",
        "t",
    ),
    (
        "SELECT (DATE '2020-01-01', DATE '2020-02-01') OVERLAPS (DATE '2020-02-01', DATE '2020-03-01')",
        "f",
    ),
    (
        "SELECT (DATE '2020-01-01', INTERVAL '10 days') OVERLAPS (DATE '2020-01-05', INTERVAL '1 day')",
        "t",
    ),
    (
        "SELECT (TIMESTAMP '2020-01-01 10:00', TIMESTAMP '2020-01-01 11:00') OVERLAPS (TIMESTAMP '2020-01-01 10:30', INTERVAL '1 hour')",
        "t",
    ),
    ("SELECT DATE '2020-01-05' - DATE '2020-01-01'", "4"),
    ("SELECT DATE '2020-01-05' - '2020-01-01'", "4"),
    ("SELECT '2020-01-05' - DATE '2020-01-01'", "4"),
    ("SELECT DATE '2020-01-05' + 7", "2020-01-12"),
    ("SELECT 7 + DATE '2020-01-05'", "2020-01-12"),
    ("SELECT DATE '2020-01-05' - 7", "2019-12-29"),
    ("SELECT DATE '2020-01-05' + 7 - DATE '2020-01-01'", "11"),
    ("SELECT (DATE '2020-01-05' - DATE '2020-01-01') * 2", "8"),
    ("SELECT (DATE '2020-01-05' - DATE '2020-01-01') / 3", "1"),
    (
        "SELECT DATE '2020-01-05' + INTERVAL '1 day'",
        "2020-01-06 00:00:00",
    ),
    (
        "SELECT INTERVAL '1 day' + DATE '2020-01-05'",
        "2020-01-06 00:00:00",
    ),
    (
        "SELECT DATE '2020-01-05' + INTERVAL '1 day' + INTERVAL '1 hour'",
        "2020-01-06 01:00:00",
    ),
    ("SELECT DATE '2020-01-05' + (1 + 1)", "2020-01-07"),
    (
        "SELECT (DATE '2020-01-05' - DATE '2020-01-01')::text || ' days'",
        "4 days",
    ),
    ("SELECT (DATE '2020-01-05' + 1)::text", "2020-01-06"),
    (
        "SELECT make_interval(years => 1, days => 10)",
        "1 year 10 days",
    ),
    ("SELECT make_interval(hours => 3)", "03:00:00"),
    ("SELECT make_interval(days => 1 + 1)", "2 days"),
    ("SELECT make_interval(1, 2, 3, 4)", "1 year 2 mons 25 days"),
    ("SELECT make_interval(secs => 1.5)", "00:00:01.5"),
    ("SELECT justify_days('35 days')", "1 mon 5 days"),
    ("SELECT justify_hours('27 hours')", "1 day 03:00:00"),
    (
        "SELECT justify_interval('1 mon -1 hour')",
        "29 days 23:00:00",
    ),
    (
        "SELECT date_bin('15 minutes', TIMESTAMP '2020-02-11 15:44:17', TIMESTAMP '2001-01-01')",
        "2020-02-11 15:30:00",
    ),
    ("SELECT encode('abc', 'hex')", "616263"),
    ("SELECT encode('abc'::bytea, 'base64')", "YWJj"),
    ("SELECT decode('616263', 'hex')", r"\x616263"),
    (
        "SELECT sha256('a')",
        r"\xca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb",
    ),
    (
        "SELECT sha512('a'::bytea)",
        r"\x1f40fc92da241694750979ee6cf582f2d5d7d28e18335de05abc54d0560e0f5302860c652bf08d560252aa5e74210546f369fbbbce8c12cfc7957b2652fe9a75",
    ),
    (
        "SELECT encode(sha224('a'), 'hex')",
        "abd37534c7d9a2efb9465de931cd7055ffdb8879563ae98078d6d6d5",
    ),
    ("SELECT sin(0)", "0"),
    ("SELECT cos(0)", "1"),
    ("SELECT tan(0)", "0"),
    ("SELECT cot(1)", "0.6420926159343306"),
    ("SELECT asin(1)", "1.5707963267948966"),
    ("SELECT acos(1)", "0"),
    ("SELECT atan(1)", "0.7853981633974483"),
    ("SELECT atan2(1, 1)", "0.7853981633974483"),
    ("SELECT sinh(0)", "0"),
    ("SELECT cosh(0)", "1"),
    ("SELECT tanh(0)", "0"),
    ("SELECT degrees(pi())", "180"),
    ("SELECT radians(180)", "3.141592653589793"),
    ("SELECT pi()", "3.141592653589793"),
    ("SELECT log(100)", "2"),
    ("SELECT log(100.0::float8)", "2"),
    ("SELECT div(7, 2)", "3"),
    ("SELECT div(-7, 2)", "-3"),
    ("SELECT gcd(12, 18)", "6"),
    ("SELECT lcm(4, 6)", "12"),
    ("SELECT gcd(12::bigint, 18)", "6"),
    ("SELECT factorial(5)", "120"),
    ("SELECT width_bucket(5.35, 0.024, 10.06, 5)", "3"),
    ("SELECT num_nulls(1, NULL, 2)", "1"),
    ("SELECT num_nonnulls(1, NULL, 2)", "2"),
    ("SELECT regexp_count('banana', 'a')", "3"),
    ("SELECT regexp_like('Hello', 'h', 'i')", "t"),
    ("SELECT regexp_replace('aab', 'a*', 'x', 'g')", "xxbx"),
    ("SELECT 2 ^ 3 = 8", "t"),
    ("SELECT 1 < 2 ^ 2", "t"),
    ("SELECT 'x' || 2 ^ 2", "x4"),
    ("SELECT 1 + 2 ^ 2 * 3", "13"),
    ("SELECT @ -3 * 2", "6"),
    ("SELECT (ARRAY[3,1,2])[1:2] || 9", "{3,1,9}"),
    (
        "SELECT * FROM generate_series(DATE '2020-01-01', DATE '2020-01-03', INTERVAL '1 day') g",
        "2020-01-01 00:00:00+00 ; 2020-01-02 00:00:00+00 ; 2020-01-03 00:00:00+00",
    ),
    (
        "SELECT g::date FROM generate_series(DATE '2020-01-01', '2020-01-03', '1 day') g",
        "2020-01-01 ; 2020-01-02 ; 2020-01-03",
    ),
    (
        "SELECT * FROM generate_series(TIMESTAMP '2020-01-31', TIMESTAMP '2020-04-30', '1 month') AS g(at)",
        "2020-01-31 00:00:00 ; 2020-02-29 00:00:00 ; 2020-03-29 00:00:00 ; 2020-04-29 00:00:00",
    ),
    (
        "SELECT generate_series(TIMESTAMP '2020-01-01', '2020-01-01 02:00', '1 hour')",
        "2020-01-01 00:00:00 ; 2020-01-01 01:00:00 ; 2020-01-01 02:00:00",
    ),
    ("SELECT * FROM generate_series(1, 3) g", "1 ; 2 ; 3"),
    (
        "SELECT m FROM regexp_matches('foobarbequebaz', '(ba)(.)', 'g') AS m",
        "{ba,r} ; {ba,z}",
    ),
    (
        "SELECT m[2] FROM regexp_matches('foobarbequebaz', '(ba)(.)', 'g') AS m",
        "r ; z",
    ),
    ("SELECT regexp_matches('foobar', 'o+')", "{oo}"),
    (
        "SELECT DATE '2020-01-01' + i FROM generate_series(0, 2) i",
        "2020-01-01 ; 2020-01-02 ; 2020-01-03",
    ),
    (
        "SELECT DATE '2020-01-01' + i * 7 FROM generate_series(0, 2) i",
        "2020-01-01 ; 2020-01-08 ; 2020-01-15",
    ),
    (
        "SELECT DATE '2020-01-01' - (i + 1) FROM generate_series(0, 2) i",
        "2019-12-31 ; 2019-12-30 ; 2019-12-29",
    ),
    ("SELECT x[1:1] FROM (SELECT ARRAY[1,2] AS x) t", "{1}"),
];

#[test]
fn whole_queries_are_answered_as_in_postgresql() {
    people().agrees(ANSWERS);
}
