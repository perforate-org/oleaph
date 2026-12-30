//! What an error says of the table that something does not go with.

use super::client::{Client, over};
use super::fill;

#[test]
fn an_error_names_what_is_broken() {
    over(95, async |server| {
        let mut client = Client::of(server).await;
        let made = client
            .sql(
                "CREATE TABLE zz (id INT PRIMARY KEY, e TEXT UNIQUE NOT NULL CHECK (length(e) < 4), \
                 p INT REFERENCES zz, UNIQUE (p, e)); \
                 INSERT INTO zz VALUES (1, 'a', NULL), (3, 'd', 1); \
                 CREATE TABLE up (id INT PRIMARY KEY, p INT CONSTRAINT to_zz REFERENCES zz)",
            )
            .await;
        assert_eq!(made, "CREATE TABLE, INSERT 0 2, CREATE TABLE, idle");
        // As PostgreSQL 16 says them, but for the row that does not go.
        let double = "M duplicate key value violates unique constraint";
        for (sql, wanted) in [
            (
                "INSERT INTO zz VALUES (1, 'b')",
                &[
                    &*format!("{double} \"zz_pkey\""),
                    "D Key (id)=(1) already exists.",
                    "s public",
                    "t zz",
                    "n zz_pkey",
                ][..],
            ),
            (
                "INSERT INTO zz VALUES (4, 'f'), (5, 'f')",
                &[
                    &format!("{double} \"zz_e_key\""),
                    "D Key (e)=(f) already exists.",
                    "s public",
                    "t zz",
                    "n zz_e_key",
                ],
            ),
            (
                "UPDATE zz SET e = 'd' WHERE id = 1",
                &[
                    &format!("{double} \"zz_e_key\""),
                    "D Key (e)=(d) already exists.",
                    "s public",
                    "t zz",
                    "n zz_e_key",
                ],
            ),
            (
                "INSERT INTO zz VALUES (2, NULL)",
                &[
                    "M null value in column \"e\" of relation \"zz\" violates not-null constraint",
                    "s public",
                    "t zz",
                    "c e",
                ],
            ),
            (
                "INSERT INTO zz VALUES (2, 'abcde')",
                &[
                    "M new row for relation \"zz\" violates check constraint \"zz_e_check\"",
                    "s public",
                    "t zz",
                    "n zz_e_check",
                ],
            ),
            (
                "INSERT INTO up VALUES (2, 9)",
                &[
                    "M insert or update on table \"up\" violates foreign key constraint \"to_zz\"",
                    "s public",
                    "t up",
                    "n to_zz",
                ],
            ),
            (
                "DELETE FROM zz WHERE id = 1",
                &[
                    "M update or delete on table \"zz\" violates foreign key constraint \
                     \"zz_p_fkey\" on table \"zz\"",
                    "s public",
                    "t zz",
                    "n zz_p_fkey",
                ],
            ),
            (
                "BEGIN; INSERT INTO zz VALUES (1, 'b'); COMMIT",
                &[
                    &format!("{double} \"zz_pkey\""),
                    "D Key (id)=(1) already exists.",
                    "s public",
                    "t zz",
                    "n zz_pkey",
                ],
            ),
        ] {
            assert_eq!(client.fields(sql).await, wanted, "{sql}");
        }
        let _back = client.sql("ROLLBACK").await;
    });
}

#[test]
fn a_row_may_give_way_to_a_constraint_by_its_name() {
    over(96, async |server| {
        let mut client = Client::of(server).await;
        let made = "CREATE TABLE zz (id INT PRIMARY KEY, a INT, b TEXT, CONSTRAINT pair UNIQUE (a, b)); \
                    INSERT INTO zz VALUES (1, 5, 'x')";
        assert_eq!(client.sql(made).await, "CREATE TABLE, INSERT 0 1, idle");
        for (sql, wanted) in [
            (
                "INSERT INTO zz VALUES (2, 5, 'x') ON CONFLICT ON CONSTRAINT pair DO NOTHING",
                "INSERT 0 0, idle",
            ),
            (
                "INSERT INTO zz VALUES (1, 6, 'y') ON CONFLICT ON CONSTRAINT zz_pkey \
                 DO UPDATE SET a = excluded.a",
                "INSERT 0 1, idle",
            ),
            (
                "INSERT INTO zz VALUES (2, 6, 'x') ON CONFLICT ON CONSTRAINT zz_pkey DO NOTHING",
                "error 23505, idle",
            ),
            (
                "INSERT INTO zz VALUES (2, 6, 'x') ON CONFLICT ON CONSTRAINT none DO NOTHING",
                "error 42704, idle",
            ),
        ] {
            assert_eq!(client.sql(sql).await, wanted, "{sql}");
        }
    });
}

#[test]
fn a_block_goes_on_from_a_savepoint_once_a_key_was_there_already() {
    over(129, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for (sql, wanted) in [
            ("BEGIN; SAVEPOINT a", "BEGIN, SAVEPOINT, within"),
            ("INSERT INTO t VALUES (1, 'uno')", "error 23505, failed"),
            ("ROLLBACK TO a", "ROLLBACK, within"),
            ("INSERT INTO t VALUES (3, 'three')", "INSERT 0 1, within"),
            ("INSERT INTO t VALUES (3, 'tres')", "error 23505, failed"),
            ("ROLLBACK TO a; COMMIT", "ROLLBACK, COMMIT, idle"),
            // Nothing goes on after these, which are told of in the end.
            (
                "INSERT INTO t VALUES (4, 'four'); INSERT INTO t VALUES (4, 'cuatro')",
                "INSERT 0 1, INSERT 0 1, error 23505, idle",
            ),
        ] {
            assert_eq!(client.sql(sql).await, wanted, "{sql}");
        }
    });
}
