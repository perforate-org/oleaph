//! What sequences gave a connection, which it may ask for again.

use super::client::{Client, over};
use super::follow;

#[test]
fn a_connection_may_ask_for_the_numbers_that_it_was_given() {
    over(60, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let script = [
            ("CREATE SEQUENCE s", "CREATE SEQUENCE, idle"),
            ("CREATE TABLE before (id INT)", "CREATE TABLE, idle"),
            (
                "CREATE TABLE t (id SERIAL, a INT, b INT)",
                "CREATE TABLE, idle",
            ),
            (
                "SELECT relname FROM pg_class WHERE relkind = 'S' ORDER BY relname",
                "gives [relname:19], (s), (t_id_seq), SELECT 2, idle",
            ),
            ("CREATE SEQUENCE own OWNED BY t.b", "CREATE SEQUENCE, idle"),
            (
                "SELECT s.relname, t.relname AS of FROM pg_class s \
                 JOIN pg_depend d ON d.objid = s.oid \
                 JOIN pg_class t ON t.oid = d.refobjid \
                 WHERE s.relkind = 'S' AND d.deptype = 'a' AND s.relname = 'own'",
                "gives [relname:19 of:19], (own t), SELECT 1, idle",
            ),
            ("SELECT currval('s')", "error 55000, idle"),
            ("SELECT lastval()", "error 55000, idle"),
            ("SELECT currval('none')", "error 42P01, idle"),
            (
                "SELECT nextval('s') AS n",
                "gives [n:20], (1), SELECT 1, idle",
            ),
            ("INSERT INTO t (a) VALUES (1), (2)", "INSERT 0 2, idle"),
            (
                "SELECT currval('s') AS s, lastval() AS l, \
                 currval(pg_get_serial_sequence('t', 'id')) AS t, \
                 currval(pg_get_serial_sequence('t', 'a')) AS a",
                "gives [s:20 l:20 t:20 a:20], (1 2 2 -), SELECT 1, idle",
            ),
            (
                "INSERT INTO t (a) VALUES (currval('t_id_seq'))",
                "INSERT 0 1, idle",
            ),
            (
                "SELECT a FROM t WHERE id = lastval()",
                "gives [a:23], (2), SELECT 1, idle",
            ),
        ];
        follow(&mut one, &script).await;
        follow(&mut other, &[("SELECT lastval()", "error 55000, idle")]).await;
        let forgotten = [
            // One that is still to be given is none that it was given.
            (
                "SELECT setval('s', 9, false) AS n",
                "gives [n:20], (9), SELECT 1, idle",
            ),
            (
                "SELECT currval('s') AS n",
                "gives [n:20], (1), SELECT 1, idle",
            ),
            ("DISCARD ALL", "DISCARD ALL, idle"),
            ("SELECT currval('s')", "error 55000, idle"),
        ];
        follow(&mut one, &forgotten).await;
    });
}

#[test]
fn a_transaction_asks_for_numbers_of_sequences_that_it_made() {
    over(61, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            ("BEGIN", "BEGIN, within"),
            ("CREATE SEQUENCE s MAXVALUE 2", "CREATE SEQUENCE, within"),
            (
                "SELECT setval('s', 2) AS n",
                "gives [n:20], (2), SELECT 1, within",
            ),
            (
                "SELECT currval('s') AS n",
                "gives [n:20], (2), SELECT 1, within",
            ),
            ("COMMIT", "COMMIT, idle"),
            ("SELECT nextval('s')", "error 2200H, idle"),
            ("SELECT setval('s', 3)", "error 22003, idle"),
            ("SELECT nextval('none')", "error 42P01, idle"),
            ("CREATE SEQUENCE s", "error 42P07, idle"),
            ("CREATE SEQUENCE z INCREMENT 0", "error 22023, idle"),
            (
                "CREATE TABLE t (id INT DEFAULT nextval('s'))",
                "CREATE TABLE, idle",
            ),
            ("DROP SEQUENCE s", "error 2BP01, idle"),
        ];
        follow(&mut one, &script).await;
    });
}

//= docs/tables.md#numbers-and-uuids
//# A rollback gives no number back and takes no `setval` back.
#[test]
fn a_transaction_that_is_undone_gives_no_number_back() {
    over(62, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            ("CREATE SEQUENCE s", "CREATE SEQUENCE, idle"),
            ("BEGIN", "BEGIN, within"),
            (
                "SELECT nextval('s') AS n",
                "gives [n:20], (1), SELECT 1, within",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT nextval('s') AS n",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            (
                "SELECT setval('s', 40) AS n",
                "gives [n:20], (40), SELECT 1, within",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT nextval('s') AS n",
                "gives [n:20], (41), SELECT 1, idle",
            ),
        ];
        follow(&mut one, &script).await;
    });
}
