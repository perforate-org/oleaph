//! What `PostgreSQL` makes of the numbers of a group.

use super::people;

/// Queries, and what `PostgreSQL` 16 answers to each. It gives a `numeric` for the deviation
/// of integers, with more digits than there are here.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT round(stddev(age)::numeric, 6), round(stddev_samp(age)::numeric, 6), round(stddev_pop(age)::numeric, 6) FROM person",
        "8.185353 | 8.185353 | 6.683313",
    ),
    (
        "SELECT round(variance(age)::numeric, 6)::double precision, round(var_samp(age)::numeric, 6)::double precision, round(var_pop(age)::numeric, 6)::double precision FROM person",
        "67 | 67 | 44.666667",
    ),
    (
        "SELECT variance(age::double precision), stddev(DISTINCT 2.5::double precision), var_pop(2.5::double precision) FROM person",
        "67 | NULL | 0",
    ),
    (
        "SELECT id, stddev(age), stddev_pop(age)::int, variance(age), var_pop(age)::int FROM person GROUP BY id ORDER BY id",
        "1 | NULL | 0 | NULL | 0 ; 2 | NULL | 0 | NULL | 0 ; 3 | NULL | NULL | NULL | NULL ; 4 | NULL | 0 | NULL | 0",
    ),
    (
        "SELECT round(variance(age) FILTER (WHERE id < 3)::numeric, 3)::double precision, stddev(age) FILTER (WHERE id > 9) FROM person",
        "60.5 | NULL",
    ),
    (
        "SELECT id, round(stddev(age) OVER (ORDER BY id)::numeric, 4) FROM person ORDER BY id",
        "1 | NULL ; 2 | 7.7782 ; 3 | 7.7782 ; 4 | 8.1854",
    ),
    (
        "SELECT bit_and(age), bit_or(age), bit_xor(age), bit_xor(DISTINCT size) FROM person, city",
        "8 | 63 | 46 | 6",
    ),
    (
        "SELECT bit_and(age), bit_or(age) FROM person WHERE id = 3",
        "NULL | NULL",
    ),
    (
        "SELECT city.id, bit_or(since) AS all_of FROM lives JOIN city ON dst = city.id GROUP BY city.id HAVING bit_and(since) > 2000 ORDER BY city.id",
        "10 | 2001 ; 20 | 2003 ; 30 | 2004",
    ),
    (
        "SELECT v.n, l.c, l.m FROM (VALUES (1), (2)) v(n), LATERAL (SELECT count(*), v.n + 1 FROM person WHERE false) l(c, m) ORDER BY v.n",
        "1 | 0 | 2 ; 2 | 0 | 3",
    ),
];

#[test]
fn numbers_spread_and_have_bits_as_in_postgresql() {
    people().agrees(ANSWERS);
}
