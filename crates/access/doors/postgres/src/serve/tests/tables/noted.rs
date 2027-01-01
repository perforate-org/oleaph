//! What a connection is told of what a statement declares or takes away.

use super::super::client::{Client, over};

/// Has `client` run each of `script`, whose fields are to be those beside it.
async fn told(client: &mut Client, script: &[(&str, &[&str])]) {
    for (sql, fields) in script {
        assert_eq!(client.fields(sql).await, *fields, "{sql}");
    }
}

#[test]
fn what_is_as_it_was_to_be_in_a_table_is_told_as_skipped() {
    over(172, async |server| {
        let mut one = Client::of(server).await;
        let script: [(&str, &[&str]); 14] = [
            ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
            (
                "CREATE TABLE IF NOT EXISTS t (id INT)",
                &["V NOTICE", "M relation \"t\" already exists, skipping"],
            ),
            (
                "CREATE TABLE IF NOT EXISTS t AS SELECT 1 AS x",
                &["V NOTICE", "M relation \"t\" already exists, skipping"],
            ),
            (
                "CREATE TABLE IF NOT EXISTS t (LIKE t)",
                &["V NOTICE", "M relation \"t\" already exists, skipping"],
            ),
            ("CREATE INDEX i ON t (v)", &[]),
            (
                "CREATE INDEX IF NOT EXISTS i ON t (v)",
                &["V NOTICE", "M relation \"i\" already exists, skipping"],
            ),
            (
                "CREATE INDEX i ON t (v)",
                &["M relation \"i\" already exists"],
            ),
            (
                "ALTER TABLE t ADD COLUMN IF NOT EXISTS v INT",
                &[
                    "V NOTICE",
                    "M column \"v\" of relation \"t\" already exists, skipping",
                ],
            ),
            (
                "ALTER TABLE t DROP COLUMN IF EXISTS z",
                &[
                    "V NOTICE",
                    "M column \"z\" of relation \"t\" does not exist, skipping",
                ],
            ),
            (
                "ALTER TABLE t DROP CONSTRAINT IF EXISTS z",
                &[
                    "V NOTICE",
                    "M constraint \"z\" of relation \"t\" does not exist, skipping",
                ],
            ),
            (
                "ALTER TABLE t DROP COLUMN z",
                &["M column \"z\" of relation \"t\" does not exist"],
            ),
            (
                "ALTER TABLE t ADD CONSTRAINT t_pkey UNIQUE (v)",
                &["M constraint \"t_pkey\" for relation \"t\" already exists"],
            ),
            (
                "ALTER TABLE IF EXISTS no DROP COLUMN z",
                &["V NOTICE", "M relation \"no\" does not exist, skipping"],
            ),
            (
                "ALTER TABLE s.no DROP COLUMN z",
                &["M relation \"s.no\" does not exist"],
            ),
        ];
        told(&mut one, &script).await;
        let made = one
            .sql("CREATE TABLE IF NOT EXISTS t AS SELECT 1 AS x")
            .await;
        assert_eq!(made, "note 00000, CREATE TABLE AS, idle");
        for (sql, code) in [
            ("DROP INDEX no", "error 42704, idle"),
            ("ALTER INDEX no RENAME TO nor", "error 42P01, idle"),
            ("DROP VIEW t", "error 42809, idle"),
        ] {
            assert_eq!(one.sql(sql).await, code, "{sql}");
        }
    });
}

#[test]
fn what_is_as_it_was_to_be_is_told_as_skipped() {
    over(174, async |server| {
        let mut one = Client::of(server).await;
        let script: [(&str, &[&str]); 13] = [
            (
                "DROP TABLE IF EXISTS no, s.nor",
                &[
                    "V NOTICE",
                    "M table \"no\" does not exist, skipping",
                    "V NOTICE",
                    "M table \"nor\" does not exist, skipping",
                ],
            ),
            ("DROP INDEX no", &["M index \"no\" does not exist"]),
            (
                "DROP SEQUENCE IF EXISTS no",
                &["V NOTICE", "M sequence \"no\" does not exist, skipping"],
            ),
            (
                "DROP MATERIALIZED VIEW IF EXISTS no",
                &[
                    "V NOTICE",
                    "M materialized view \"no\" does not exist, skipping",
                ],
            ),
            (
                "DROP TYPE IF EXISTS no",
                &["V NOTICE", "M type \"no\" does not exist, skipping"],
            ),
            (
                "CREATE SCHEMA IF NOT EXISTS public",
                &["V NOTICE", "M schema \"public\" already exists, skipping"],
            ),
            ("DROP SCHEMA no", &["M schema \"no\" does not exist"]),
            ("CREATE TYPE mood AS ENUM ('a')", &[]),
            (
                "ALTER TYPE mood ADD VALUE IF NOT EXISTS 'a'",
                &["V NOTICE", "M enum label \"a\" already exists, skipping"],
            ),
            (
                "ALTER TYPE no ADD VALUE IF NOT EXISTS 'a'",
                &["M type \"no\" does not exist"],
            ),
            (
                "CREATE TYPE mood AS ENUM ('a')",
                &["M type \"mood\" already exists"],
            ),
            ("DROP DOMAIN mood", &["M \"mood\" is not a domain"]),
            (
                "ALTER TYPE mood RENAME VALUE 'b' TO 'c'",
                &["M \"b\" is not an existing enum label"],
            ),
        ];
        told(&mut one, &script).await;
    });
}

#[test]
fn what_needs_something_is_told_when_that_is_to_go() {
    over(173, async |server| {
        let mut one = Client::of(server).await;
        let hint = "H Use DROP ... CASCADE to drop the dependent objects too.";
        let script: [(&str, &[&str]); 19] = [
            ("CREATE TABLE a (id INT PRIMARY KEY, x INT)", &[]),
            ("CREATE TABLE b (id INT PRIMARY KEY REFERENCES a)", &[]),
            ("CREATE TABLE \"C\" (id INT REFERENCES b)", &[]),
            (
                "TRUNCATE a",
                &[
                    "M cannot truncate a table referenced in a foreign key constraint",
                    "D Table \"b\" references \"a\".",
                    "H Truncate table \"b\" at the same time, or use TRUNCATE ... CASCADE.",
                ],
            ),
            (
                "TRUNCATE a CASCADE",
                &[
                    "V NOTICE",
                    "M truncate cascades to table \"b\"",
                    "V NOTICE",
                    "M truncate cascades to table \"C\"",
                ],
            ),
            (
                "DROP TABLE a, b",
                &[
                    "M cannot drop desired object(s) because other objects depend on them",
                    "D constraint C_id_fkey on table \"C\" depends on table b",
                    hint,
                ],
            ),
            (
                "ALTER TABLE a DROP CONSTRAINT a_pkey",
                &[
                    "M cannot drop constraint a_pkey on table a because other objects depend on it",
                    "D constraint b_id_fkey on table b depends on index a_pkey",
                    hint,
                ],
            ),
            (
                "DROP INDEX a_pkey",
                &[
                    "M cannot drop index a_pkey because constraint a_pkey on table a requires it",
                    "H You can drop constraint a_pkey on table a instead.",
                ],
            ),
            (
                "DROP TABLE b CASCADE",
                &[
                    "V NOTICE",
                    "M drop cascades to constraint C_id_fkey on table \"C\"",
                ],
            ),
            ("CREATE VIEW v AS SELECT x FROM a", &[]),
            ("CREATE MATERIALIZED VIEW w AS SELECT x FROM v", &[]),
            (
                "DROP TABLE a",
                &[
                    "M cannot drop table a because other objects depend on it",
                    "D view v depends on table a\nmaterialized view w depends on view v",
                    hint,
                ],
            ),
            (
                "DROP VIEW w",
                &[
                    "M \"w\" is not a view",
                    "H Use DROP MATERIALIZED VIEW to remove a materialized view.",
                ],
            ),
            ("ALTER TABLE v DROP COLUMN x", &["M \"v\" is not a table"]),
            (
                "ALTER TABLE a DROP COLUMN x CASCADE",
                &[
                    "V NOTICE",
                    "M drop cascades to 2 other objects",
                    "D drop cascades to view v\ndrop cascades to materialized view w",
                ],
            ),
            ("CREATE TABLE s (id SERIAL)", &[]),
            (
                "DROP SEQUENCE s_id_seq",
                &[
                    "M cannot drop sequence s_id_seq because column id of table s requires it",
                    "H You can drop column id of table s instead.",
                ],
            ),
            ("DROP TABLE a", &[]),
            ("DROP TABLE a", &["M table \"a\" does not exist"]),
        ];
        told(&mut one, &script).await;
    });
}
