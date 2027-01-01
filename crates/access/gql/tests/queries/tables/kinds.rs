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

/// Hosts by their addresses, and networks.
const HOSTS: &[&str] = &[
    "INSERT INTO host (no, ip) VALUES (1, '10.1.2.3'), (2, '10.1.2.3/8'), (3, '::1'), (4, '9.255.255.255'), (5, NULL), (6, '10.1.2.3'), (7, '10.1.0.0/16')",
    "INSERT INTO host (no) VALUES (8)",
    "INSERT INTO net VALUES ('10', 'ten'), ('10.1/16', 'part'), ('0.0.0.0/0', 'all'), ('::/0', 'long'), ('10.2.0.0/16', 'other')",
];

/// Queries of these, and what `PostgreSQL` 18 answers to each.
const OF_HOSTS: &[(&str, &str)] = &[
    (
        "SELECT h.ip FROM host h ORDER BY h.ip",
        "9.255.255.255 ; 10.1.2.3/8 ; 10.1.0.0/16 ; 10.1.2.3 ; 10.1.2.3 ; 192.0.2.1 ; ::1 ; NULL",
    ),
    (
        "SELECT h.no FROM host h WHERE h.ip = '10.1.2.3' ORDER BY 1",
        "1 ; 6",
    ),
    (
        "SELECT h.no FROM host h WHERE h.ip > '10.1.2.3' ORDER BY 1",
        "3 ; 8",
    ),
    (
        "SELECT h.no FROM host h WHERE h.ip IN ('::1', '10.1.2.3/8') ORDER BY 1",
        "2 ; 3",
    ),
    (
        "SELECT h.no FROM host h WHERE h.ip <<= '10.1/16' ORDER BY 1",
        "1 ; 6 ; 7",
    ),
    (
        "SELECT h.no, n.name FROM host h JOIN net n ON h.ip << n.at ORDER BY 1, 2",
        "1 | all ; 1 | part ; 1 | ten ; 2 | all ; 3 | long ; 4 | all ; 6 | all ; 6 | part ; 6 | ten ; 7 | all ; 7 | ten ; 8 | all",
    ),
    (
        "SELECT h.no, n.name FROM host h JOIN net n ON h.ip = n.at ORDER BY 1, 2",
        "7 | part",
    ),
    (
        "SELECT n.name, n.at FROM net n WHERE n.at = '10.1.0.0/16' ORDER BY 1",
        "part | 10.1.0.0/16",
    ),
    (
        "SELECT n.at, count(*) FROM net n GROUP BY n.at ORDER BY 1",
        "0.0.0.0/0 | 1 ; 10.0.0.0/8 | 1 ; 10.1.0.0/16 | 1 ; 10.2.0.0/16 | 1 ; ::/0 | 1",
    ),
    (
        "SELECT max(h.ip), min(h.ip) FROM host h",
        "::1 | 9.255.255.255",
    ),
    (
        "SELECT h.ip::text, host(h.ip), masklen(h.ip), family(h.ip) FROM host h WHERE h.no < 4 ORDER BY h.no",
        "10.1.2.3/32 | 10.1.2.3 | 32 | 4 ; 10.1.2.3/8 | 10.1.2.3 | 8 | 4 ; ::1/128 | ::1 | 128 | 6",
    ),
    (
        "SELECT h.ip + 1, h.ip - 1, network(h.ip), broadcast(h.ip) FROM host h WHERE h.no < 4 ORDER BY h.no",
        "10.1.2.4 | 10.1.2.2 | 10.1.2.3/32 | 10.1.2.3 ; 10.1.2.4/8 | 10.1.2.2/8 | 10.0.0.0/8 | 10.255.255.255/8 ; ::2 | :: | ::1/128 | ::1",
    ),
    (
        "SELECT h.ip || '' FROM host h WHERE h.no = 1",
        "10.1.2.3/32",
    ),
    (
        "SELECT h.no FROM host h WHERE host(h.ip) LIKE '10.%' ORDER BY 1",
        "1 ; 2 ; 6 ; 7",
    ),
    (
        "SELECT DISTINCT network(set_masklen(h.ip, 8)) FROM host h WHERE family(h.ip) = 4 ORDER BY 1",
        "9.0.0.0/8 ; 10.0.0.0/8 ; 192.0.0.0/8",
    ),
    (
        "SELECT array_agg(n.at ORDER BY n.at DESC) FROM net n WHERE n.at << '10/8'::cidr",
        "{10.2.0.0/16,10.1.0.0/16}",
    ),
    (
        "SELECT coalesce(h.ip, '127.0.0.1') FROM host h WHERE h.ip IS NULL",
        "127.0.0.1",
    ),
    (
        "SELECT h.no FROM host h WHERE h.ip BETWEEN '10.0.0.0' AND '10.255.0.0' ORDER BY 1",
        "1 ; 6 ; 7",
    ),
    (
        "SELECT to_jsonb(h.ip) FROM host h WHERE h.no < 3 ORDER BY h.no",
        "\"10.1.2.3\" ; \"10.1.2.3/8\"",
    ),
    (
        "SELECT h.ip FROM host h WHERE h.ip = ANY ('{10.1.2.3,::1}'::inet[]) ORDER BY 1",
        "10.1.2.3 ; 10.1.2.3 ; ::1",
    ),
    (
        "SELECT a.no, b.no FROM host a JOIN host b ON a.ip = b.ip AND a.no < b.no ORDER BY 1, 2",
        "1 | 6",
    ),
    (
        "SELECT inet_same_family(h.ip, '::1') FROM host h WHERE h.no < 4 ORDER BY h.no",
        "f ; f ; t",
    ),
];

#[test]
fn an_address_is_what_it_is_in_postgresql() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE host (no INTEGER PRIMARY KEY, ip INET DEFAULT '192.0.2.1', CHECK (NOT ip << '224.0.0.0/4'))");
    asked.does("CREATE INDEX ON host (ip)");
    asked.does("CREATE TABLE net (at CIDR UNIQUE, name TEXT)");
    for text in HOSTS {
        asked.changes(text);
    }
    asked.agrees(OF_HOSTS);
    asked.change_fails(
        "INSERT INTO host VALUES (9, '224.0.0.1')",
        "does not meet host_ip_check",
    );
    asked.change_fails("INSERT INTO net VALUES ('10.0.0.0/8')", "only one may");
    asked.change_fails(
        "INSERT INTO net VALUES ('10.0.0.1/8')",
        "invalid input syntax for type cidr: \"10.0.0.1/8\"",
    );
}
