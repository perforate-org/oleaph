//! Domains, as connections have them.

use super::super::client::{Client, over};
use super::super::follow;

#[test]
fn a_domain_is_told_of_by_its_name_and_its_values_by_what_they_are() {
    over(164, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE DOMAIN positive AS INT CHECK (VALUE > 0)",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE DOMAIN email AS TEXT NOT NULL CONSTRAINT has_at CHECK (VALUE LIKE '%@%')",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE TABLE p (id positive PRIMARY KEY, mail email)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO p VALUES (1, 'a@b')", "INSERT 0 1, idle"),
            ("INSERT INTO p VALUES (0, 'a@b')", "error 23514, idle"),
            ("INSERT INTO p VALUES (2, NULL)", "error 23502, idle"),
            (
                "SELECT *, 3::positive AS n FROM p",
                "gives [id:23 mail:25 n:23], (1 a@b 3), SELECT 1, idle",
            ),
            ("SELECT 0::positive", "error 23514, idle"),
            ("SELECT NULL::email", "error 23502, idle"),
            ("DROP DOMAIN positive", "error 2BP01, idle"),
            (
                "DROP DOMAIN IF EXISTS nope",
                "note 00000, DROP DOMAIN, idle",
            ),
            ("DROP DOMAIN nope", "error 42704, idle"),
            ("CREATE DOMAIN email AS TEXT", "error 42710, idle"),
            ("BEGIN", "BEGIN, within"),
            (
                "ALTER DOMAIN positive ADD CONSTRAINT low CHECK (VALUE < 9)",
                "ALTER DOMAIN, within",
            ),
            ("INSERT INTO p VALUES (8, 'c@d')", "INSERT 0 1, within"),
            ("INSERT INTO p VALUES (9, 'c@d')", "error 23514, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
            ("INSERT INTO p VALUES (9, 'c@d')", "INSERT 0 1, idle"),
            (
                "ALTER DOMAIN positive ADD CONSTRAINT low CHECK (VALUE < 9)",
                "error 23514, idle",
            ),
            (
                "COMMENT ON DOMAIN email IS 'where to write'",
                "COMMENT, idle",
            ),
            (
                "SELECT obj_description('email'::regtype, 'pg_type') AS said",
                "gives [said:25], (where to write), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_has_columns_of_domains() {
    over(165, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok')",
                "CREATE TYPE, idle",
            ),
            (
                "CREATE DOMAIN fine AS mood DEFAULT 'ok' CHECK (VALUE <> 'sad')",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE DOMAIN shop.positive AS INT CHECK (VALUE > 0)",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE DOMAIN small AS shop.positive NOT NULL CHECK (VALUE < 10)",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE TEMP TABLE t (n small, m fine)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO t (n) VALUES (3)", "INSERT 0 1, idle"),
            ("INSERT INTO t (n) VALUES (0)", "error 23514, idle"),
            ("INSERT INTO t (n) VALUES (10)", "error 23514, idle"),
            ("INSERT INTO t (n) VALUES (NULL)", "error 23502, idle"),
            (
                "INSERT INTO t (n, m) VALUES (3, 'sad')",
                "error 23514, idle",
            ),
            (
                "SELECT n, m::text AS m FROM t",
                "gives [n:23 m:25], (3 ok), SELECT 1, idle",
            ),
            // It is the same as before, and then it is not.
            ("CREATE TEMP TABLE u (n small)", "CREATE TABLE, idle"),
            (
                "ALTER DOMAIN shop.positive ADD CHECK (VALUE <> 5)",
                "ALTER DOMAIN, idle",
            ),
            ("CREATE TEMP TABLE v (n small)", "error 2BP01, idle"),
            ("TRUNCATE t, u", "TRUNCATE TABLE, idle"),
            ("DROP TABLE t, u", "DROP TABLE, idle"),
            ("CREATE TEMP TABLE v (n small)", "CREATE TABLE, idle"),
            ("INSERT INTO v VALUES (5)", "error 23514, idle"),
            ("INSERT INTO v VALUES (6)", "INSERT 0 1, idle"),
            ("CREATE TABLE s (n small)", "CREATE TABLE, idle"),
            ("INSERT INTO s SELECT n FROM v", "INSERT 0 1, idle"),
            ("CREATE TEMP TABLE w (LIKE s)", "CREATE TABLE, idle"),
            ("INSERT INTO w VALUES (5)", "error 23514, idle"),
            // Wherever names are looked for, it is the same one.
            ("SET search_path TO shop, public", "SET, idle"),
            (
                "CREATE TEMP TABLE x (n small, p positive)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO x VALUES (1, 0)", "error 23514, idle"),
            ("INSERT INTO x VALUES (1, 5)", "error 23514, idle"),
            ("INSERT INTO x VALUES (1, 1)", "INSERT 0 1, idle"),
        ];
        follow(&mut client, &script).await;
    });
}
