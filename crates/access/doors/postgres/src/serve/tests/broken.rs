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
        // As PostgreSQL 16 says them.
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
                    "D Failing row contains (2, null, null).",
                    "s public",
                    "t zz",
                    "c e",
                ],
            ),
            (
                "INSERT INTO zz VALUES (2, 'abcde')",
                &[
                    "M new row for relation \"zz\" violates check constraint \"zz_e_check\"",
                    "D Failing row contains (2, abcde, null).",
                    "s public",
                    "t zz",
                    "n zz_e_check",
                ],
            ),
            (
                "INSERT INTO up VALUES (2, 9)",
                &[
                    "M insert or update on table \"up\" violates foreign key constraint \"to_zz\"",
                    "D Key (p)=(9) is not present in table \"zz\".",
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
                    "D Key (id)=(1) is still referenced from table \"zz\".",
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
fn an_error_tells_of_a_row_as_it_would_be() {
    over(136, async |server| {
        let mut client = Client::of(server).await;
        let made = "CREATE TABLE zz (id INT PRIMARY KEY, a NUMERIC(6, 2), e TEXT, d TIMESTAMPTZ, \
                    l INT[], j JSONB, UNIQUE NULLS NOT DISTINCT (a, e), CHECK (a > 0)); \
                    CREATE TABLE up (p INT, q TEXT); \
                    INSERT INTO zz VALUES (1, 1.5, NULL); INSERT INTO up VALUES (7, NULL)";
        let done = "CREATE TABLE, CREATE TABLE, INSERT 0 1, INSERT 0 1, idle";
        assert_eq!(client.sql(made).await, done);
        let long = "\u{e9}".repeat(40);
        let cut = "\u{e9}".repeat(32);
        for (sql, wanted) in [
            (
                "INSERT INTO zz VALUES (2, 1.5, NULL)",
                "D Key (a, e)=(1.50, null) already exists.",
            ),
            (
                &*format!(
                    "INSERT INTO zz VALUES (2, -2, '{long}', '2024-01-02 03:04:05+00', '{{1,NULL}}', \
                     '{{\"a\":[1]}}')"
                ),
                &*format!(
                    "D Failing row contains (2, -2.00, {cut}..., 2024-01-02 03:04:05+00, {{1,NULL}}, \
                     {{\"a\": [1]}})."
                ),
            ),
            (
                &*format!("INSERT INTO zz VALUES (2, -3, '{cut}')"),
                &*format!("D Failing row contains (2, -3.00, {cut}, null, null, null)."),
            ),
            (
                "UPDATE zz SET id = NULL",
                "D Failing row contains (null, 1.50, null, null, null, null).",
            ),
            // Rows that were there before are not told of, but by what they name.
            (
                "ALTER TABLE up ALTER COLUMN q SET NOT NULL",
                "M column \"q\" of relation \"up\" contains null values",
            ),
            (
                "ALTER TABLE up ADD CONSTRAINT few CHECK (p < 5)",
                "M check constraint \"few\" of relation \"up\" is violated by some row",
            ),
            (
                "ALTER TABLE up ADD FOREIGN KEY (p) REFERENCES zz",
                "D Key (p)=(7) is not present in table \"zz\".",
            ),
        ] {
            let fields = client.fields(sql).await;
            assert!(
                fields.iter().any(|field| field == wanted),
                "{sql}: {fields:?}"
            );
        }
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
fn a_savepoint_that_was_released_is_not_there() {
    over(167, async |server| {
        let mut client = Client::of(server).await;
        let released = "BEGIN; SAVEPOINT a; SAVEPOINT b; RELEASE a";
        let wanted = "BEGIN, SAVEPOINT, SAVEPOINT, RELEASE, within";
        assert_eq!(client.sql(released).await, wanted);
        for sql in ["ROLLBACK TO b", "ROLLBACK TO a"] {
            assert_eq!(client.sql(sql).await, "error 3B001, failed", "{sql}");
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

#[test]
fn a_merge_says_how_many_rows_it_changed_and_which_it_may_not() {
    over(140, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for (sql, wanted) in [
            (
                "MERGE INTO t USING (VALUES (2, 'zwei'), (3, 'drei')) n(k, v) ON t.k = n.k \
                 WHEN MATCHED THEN UPDATE SET v = n.v \
                 WHEN NOT MATCHED THEN INSERT VALUES (n.k, n.v)",
                "MERGE 2, idle",
            ),
            (
                "MERGE INTO t USING (VALUES (4)) n(k) ON t.k = n.k WHEN MATCHED THEN DELETE",
                "MERGE 0, idle",
            ),
            (
                "PREPARE one (int) AS MERGE INTO t USING (SELECT $1 AS k) n ON t.k = n.k \
                 WHEN MATCHED THEN DELETE; EXECUTE one(3)",
                "PREPARE, MERGE 1, idle",
            ),
            (
                "MERGE INTO t USING (VALUES (2), (2)) n(k) ON t.k = n.k WHEN MATCHED THEN DELETE",
                "error 21000, idle",
            ),
            (
                "MERGE INTO t USING (VALUES (2)) n(k) ON t.k = n.k WHEN MATCHED THEN DELETE \
                 WHEN MATCHED THEN DO NOTHING",
                "error 42601, idle",
            ),
            (
                "BEGIN READ ONLY; MERGE INTO t USING (VALUES (2)) n(k) ON t.k = n.k \
                 WHEN MATCHED THEN DELETE",
                "BEGIN, error 25006, failed",
            ),
        ] {
            assert_eq!(client.sql(sql).await, wanted, "{sql}");
        }
    });
}
