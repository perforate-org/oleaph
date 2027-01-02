//! Clients of a server over a simulated cluster, and what they are told.

mod broken;
mod client;
mod copying;
mod crowded;
mod cursors;
mod documented;
mod doing;
mod explained;
mod guarded;
mod locks;
mod notices;
mod numbers;
mod prepared;
mod schemas;
mod tables;

use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use oleaph_doors::{Amid, Load, Store};
use oleaph_raft::rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use self::client::{Asks, Client, over};
use super::gone;
use crate::cancel::Running;
use crate::frame::Key;
use crate::line::Line;
use crate::refusal::Refusal;

#[test]
fn the_number_of_a_connection_is_never_below_zero() {
    for random in [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
        assert!(i32::try_from(super::process(random)).is_ok(), "{random}");
    }
    assert_ne!(super::process(2), super::process(u32::MAX));
}

/// Has `client` make a table `t (k, v)` that holds one and two.
async fn fill(client: &mut Client) {
    let made = client
        .sql("CREATE TABLE t (k INT PRIMARY KEY, v TEXT NOT NULL)")
        .await;
    assert_eq!(made, "CREATE TABLE, idle");
    let added = client
        .sql("INSERT INTO t (k, v) VALUES (1, 'one'), (2, 'two')")
        .await;
    assert_eq!(added, "INSERT 0 2, idle");
}

/// What `client` is told of each of `script`.
async fn follow(client: &mut Client, script: &[(&str, &str)]) {
    for (sql, told) in script {
        assert_eq!(client.sql(sql).await, *told, "{sql}");
    }
}

#[test]
fn a_statement_by_itself_is_done_and_told_of() {
    over(1, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "SELECT k, v FROM t ORDER BY k",
                    "gives [k:23 v:25], (1 one), (2 two), SELECT 2, idle",
                ),
                (
                    "UPDATE t SET v = 'uno' WHERE k = 1 RETURNING v, NULL AS n",
                    "gives [v:25 n:25], (uno -), UPDATE 1, idle",
                ),
                ("UPDATE t SET v = 'x' WHERE k = 9", "UPDATE 0, idle"),
                ("DELETE FROM t WHERE k = 2", "DELETE 1, idle"),
                (
                    "SELECT count(*) FROM t; SELECT 1 AS one",
                    "gives [count:20], (1), SELECT 1, gives [one:23], (1), SELECT 1, idle",
                ),
                (
                    "SELECT CAST('2.5' AS NUMERIC(10, 2)) AS a, CAST('2.5' AS NUMERIC) AS b",
                    "gives [a:1700(655366) b:1700], (2.50 2.5), SELECT 1, idle",
                ),
                ("", "empty, idle"),
                (" ; ", "empty, idle"),
                (
                    "SHOW server_encoding",
                    "gives [server_encoding:25], (UTF8), SHOW, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn a_statement_with_changes_beside_it_is_told_of_by_its_own() {
    over(1, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "WITH a AS (INSERT INTO t VALUES (7, 'x'), (8, 'y') RETURNING k), \
                     b AS (UPDATE t SET v = 'due' WHERE k = 2) DELETE FROM t WHERE k = 1",
                    "DELETE 1, idle",
                ),
                (
                    "WITH a AS (DELETE FROM t WHERE k > 6 RETURNING k) SELECT max(k) FROM a",
                    "gives [max:23], (8), SELECT 1, idle",
                ),
                (
                    "WITH a AS (DELETE FROM t) SELECT * FROM a",
                    "error 0A000, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn the_system_tells_of_the_tables_there_are() {
    over(3, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "SELECT relname, relnatts, relkind FROM pg_class WHERE oid = 't'::regclass",
                    "gives [relname:19 relnatts:21 relkind:18], (t 2 r), SELECT 1, idle",
                ),
                // A name or a list from 0 on is shown as `PostgreSQL` does.
                (
                    "SELECT indrelid::regclass, indkey FROM pg_index \
                     WHERE indrelid = 't'::regclass",
                    "gives [indrelid:25 indkey:22], (t 1), SELECT 1, idle",
                ),
                (
                    "SELECT atttypid FROM pg_attribute \
                     WHERE attrelid = 't'::regclass AND attname = 'v'",
                    "gives [atttypid:26], (25), SELECT 1, idle",
                ),
                (
                    "SELECT pg_get_userbyid(datdba), current_setting('server_encoding') \
                     FROM pg_database WHERE datname = current_database()",
                    "gives [pg_get_userbyid:25 current_setting:25], (me UTF8), SELECT 1, idle",
                ),
                // Its name may begin with that of the database.
                (
                    "SELECT array_agg(attname) FROM pg_attribute WHERE attnum > 0 AND \
                     attrelid = (quote_ident(current_database()) || '.public.t')::regclass",
                    "gives [array_agg:1003], ({k,v}), SELECT 1, idle",
                ),
                ("SELECT 'other.public.t'::regclass", "error 42P01, idle"),
                (
                    "SELECT '\"pg_catalog\".\"int8\"'::regtype AS a, '\"int4\"'::regtype AS b",
                    "gives [a:25 b:25], (bigint integer), SELECT 1, idle",
                ),
                ("SELECT 'none'::regclass", "error 42P01, idle"),
                // It is asked between changes as well, and in either kind of
                // transaction.
                ("BEGIN", "BEGIN, within"),
                ("INSERT INTO t VALUES (3, 'three')", "INSERT 0 1, within"),
                (
                    "SELECT count(*) FROM information_schema.tables \
                     WHERE table_schema = 'public'",
                    "gives [count:20], (1), SELECT 1, within",
                ),
                (
                    "SELECT v FROM t WHERE k = 3",
                    "gives [v:25], (three), SELECT 1, within",
                ),
                ("COMMIT", "COMMIT, idle"),
                ("BEGIN READ ONLY", "BEGIN, within"),
                (
                    "SELECT count(*) FROM pg_catalog.pg_tables WHERE schemaname = 'public'",
                    "gives [count:20], (1), SELECT 1, within",
                ),
                ("COMMIT", "COMMIT, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn a_column_says_how_long_its_values_are() {
    over(3, async |server| {
        let mut client = Client::of(server).await;
        follow(
            &mut client,
            &[
                (
                    "CREATE TABLE p (a VARCHAR(40) PRIMARY KEY, b NUMERIC(10, 2), c TEXT)",
                    "CREATE TABLE, idle",
                ),
                (
                    "SELECT * FROM p",
                    "gives [a:1043(44) b:1700(655366) c:25], SELECT 0, idle",
                ),
                (
                    "SELECT 1 AS a, 2147483648 AS b",
                    "gives [a:23 b:20], (1 2147483648), SELECT 1, idle",
                ),
                (
                    "INSERT INTO p VALUES ('it', 12.5, 'so')",
                    "INSERT 0 1, idle",
                ),
                (
                    "SELECT round(b), (b * 2)::text, concat(b, true), left(c, 1) FROM p",
                    "gives [round:1700(2490372) text:25 concat:25 left:25], (13 25.00 12.50t s), \
                     SELECT 1, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn a_query_sets_what_the_connection_is_set_to() {
    over(2, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "SELECT current_setting('jit') AS cur, set_config('jit', 'off', false) AS new",
                    "gives [cur:25 new:25], (off off), SELECT 1, idle",
                ),
                (
                    "SELECT set_config('search_path', 'public', false)",
                    "gives [set_config:25], (public), SELECT 1, idle",
                ),
                (
                    "SHOW search_path",
                    "gives [search_path:25], (public), SHOW, idle",
                ),
                (
                    "SELECT set_config('client_encoding', 'LATIN1', false)",
                    "error 22023, idle",
                ),
                (
                    "SELECT set_config('search_path', NULL, false)",
                    "gives [set_config:25], (-), SELECT 1, idle",
                ),
                (
                    "SHOW search_path",
                    "gives [search_path:25], (\"$user\", public), SHOW, idle",
                ),
                (
                    "SELECT set_config('search_path', '', false), current_schema()",
                    "gives [set_config:25 current_schema:25], ( public), SELECT 1, idle",
                ),
                (
                    "SELECT 'public.t'::regclass, current_schema()",
                    "gives [regclass:25 current_schema:25], (public.t -), SELECT 1, idle",
                ),
                ("SELECT 't'::regclass", "error 42P01, idle"),
                (
                    "SET TIME ZONE INTERVAL '+00:00' HOUR TO MINUTE",
                    "SET, TimeZone = <+00>-00, idle",
                ),
            ],
        )
        .await;
        let given = "SELECT set_config('search_path', $1, false)";
        let set = Asks::default().run(given, &[Some("mine")]).sync();
        let _done = client.told(set).await;
        let shown = client.sql("SHOW search_path").await;
        assert_eq!(shown, "gives [search_path:25], (mine), SHOW, idle");
    });
}

#[test]
fn rows_name_rows_of_other_tables() {
    over(19, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "CREATE TABLE u (k INT PRIMARY KEY, t INT, says TEXT, CONSTRAINT to_t \
                     FOREIGN KEY (t) REFERENCES t (k) DEFERRABLE INITIALLY DEFERRED)",
                    "CREATE TABLE, idle",
                ),
                ("INSERT INTO u VALUES (1, 9)", "error 23503, idle"),
                (
                    "BEGIN; INSERT INTO u VALUES (1, 9); INSERT INTO t VALUES (9, 'x'); COMMIT",
                    "BEGIN, INSERT 0 1, INSERT 0 1, COMMIT, idle",
                ),
                ("DELETE FROM t WHERE k = 9", "error 23503, idle"),
                ("ALTER TABLE t DROP CONSTRAINT t_pkey", "error 2BP01, idle"),
                ("DROP TABLE t", "error 2BP01, idle"),
                (
                    "ALTER TABLE u ADD FOREIGN KEY (says) REFERENCES t (v)",
                    "error 42830, idle",
                ),
                ("ALTER TABLE u DROP CONSTRAINT to_t", "ALTER TABLE, idle"),
                ("DELETE FROM t WHERE k = 9", "DELETE 1, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn a_transaction_says_when_it_checks_what_may_wait() {
    over(145, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                (
                    "CREATE TABLE u (k INT PRIMARY KEY, t INT, CONSTRAINT to_t \
                     FOREIGN KEY (t) REFERENCES t (k) DEFERRABLE)",
                    "CREATE TABLE, idle",
                ),
                (
                    "BEGIN; SET CONSTRAINTS ALL DEFERRED; INSERT INTO u VALUES (1, 9); \
                     INSERT INTO t VALUES (9, 'x'); SET CONSTRAINTS to_t IMMEDIATE; COMMIT",
                    "BEGIN, SET CONSTRAINTS, INSERT 0 1, INSERT 0 1, SET CONSTRAINTS, COMMIT, idle",
                ),
                (
                    "BEGIN; SET CONSTRAINTS to_t DEFERRED; INSERT INTO u VALUES (2, 8)",
                    "BEGIN, SET CONSTRAINTS, INSERT 0 1, within",
                ),
                ("SET CONSTRAINTS ALL IMMEDIATE", "error 23503, failed"),
                ("SET CONSTRAINTS ALL DEFERRED", "error 25P02, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
                // Several statements at once are one transaction.
                (
                    "SET CONSTRAINTS ALL DEFERRED; INSERT INTO u VALUES (2, 7); \
                     INSERT INTO t VALUES (7, 'y')",
                    "SET CONSTRAINTS, INSERT 0 1, INSERT 0 1, idle",
                ),
                (
                    "SET CONSTRAINTS ALL DEFERRED",
                    "note 25P01, SET CONSTRAINTS, idle",
                ),
                ("SET CONSTRAINTS none DEFERRED", "error 42704, idle"),
                ("SET CONSTRAINTS u_pkey DEFERRED", "error 42809, idle"),
                (
                    "BEGIN READ ONLY; SET CONSTRAINTS to_t DEFERRED; COMMIT",
                    "BEGIN, SET CONSTRAINTS, COMMIT, idle",
                ),
                (
                    "BEGIN READ ONLY; SET CONSTRAINTS none DEFERRED; COMMIT",
                    "BEGIN, error 42704, failed",
                ),
                ("ROLLBACK", "ROLLBACK, idle"),
                (
                    "DO $$ BEGIN SET CONSTRAINTS to_t DEFERRED; INSERT INTO u VALUES (3, 6); \
                     INSERT INTO t VALUES (6, 'z'); ANALYZE t; END $$",
                    "DO, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn what_is_stored_needs_no_looking_after() {
    over(146, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                ("ANALYZE", "ANALYZE, idle"),
                ("ANALYZE VERBOSE t (k)", "ANALYZE, idle"),
                ("ANALYZE none", "error 42P01, idle"),
                ("REINDEX TABLE CONCURRENTLY t", "REINDEX, idle"),
                ("REINDEX (VERBOSE) INDEX t_pkey", "REINDEX, idle"),
                ("REINDEX INDEX none", "error 42P01, idle"),
                (
                    "BEGIN; REINDEX TABLE t; ROLLBACK",
                    "BEGIN, REINDEX, ROLLBACK, idle",
                ),
                ("VACUUM (ANALYZE, FULL) t", "VACUUM, idle"),
                ("VACUUM none", "error 42P01, idle"),
                ("BEGIN; ANALYZE t", "BEGIN, ANALYZE, within"),
                ("VACUUM", "error 25001, failed"),
                ("ANALYZE", "error 25P02, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn rows_meet_conditions() {
    over(23, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                ("ALTER TABLE t ADD CHECK (k > 1)", "error 23514, idle"),
                (
                    "ALTER TABLE t ADD CONSTRAINT few CHECK (k < 9)",
                    "ALTER TABLE, idle",
                ),
                ("INSERT INTO t VALUES (9, 'x')", "error 23514, idle"),
                (
                    "ALTER TABLE t ADD CONSTRAINT few CHECK (k < 8)",
                    "error 42710, idle",
                ),
                ("ALTER TABLE t ADD CHECK (j < 8)", "error 42703, idle"),
                (
                    "ALTER TABLE t ADD CONSTRAINT more CHECK (k > 1) NOT VALID",
                    "ALTER TABLE, idle",
                ),
                ("INSERT INTO t VALUES (0, 'x')", "error 23514, idle"),
                (
                    "ALTER TABLE t VALIDATE CONSTRAINT more",
                    "error 23514, idle",
                ),
                (
                    "ALTER TABLE t VALIDATE CONSTRAINT none",
                    "error 42704, idle",
                ),
                (
                    "BEGIN; ALTER TABLE t DROP CONSTRAINT more; ALTER TABLE t ADD CONSTRAINT more \
                     CHECK (k > 0) NOT VALID; ALTER TABLE t VALIDATE CONSTRAINT more; COMMIT",
                    "BEGIN, ALTER TABLE, ALTER TABLE, ALTER TABLE, COMMIT, idle",
                ),
                (
                    "ALTER TABLE t ADD CHECK (now() > '2020-01-01')",
                    "error 0A000, idle",
                ),
                (
                    "BEGIN; ALTER TABLE t DROP CONSTRAINT few; INSERT INTO t VALUES (9, 'x'); \
                     COMMIT",
                    "BEGIN, ALTER TABLE, INSERT 0 1, COMMIT, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn what_fails_says_why_and_leaves_nothing() {
    over(2, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        follow(
            &mut client,
            &[
                ("SELECT FROM WHERE", "error 42601, idle"),
                ("INSERT INTO t VALUES (1, 'again')", "error 23505, idle"),
                ("INSERT INTO t (k) VALUES (3)", "error 23502, idle"),
                ("INSERT INTO t VALUES ('x', 'y')", "error 22P02, idle"),
                ("SELECT nothing FROM t", "error 42703, idle"),
                ("SELECT FROM t", "error 0A000, idle"),
                (
                    "SELECT now() AT TIME ZONE 'nowhere' FROM t",
                    "error 22023, idle",
                ),
                ("SELECT k / 0 FROM t", "error 22012, idle"),
                ("CREATE TABLE t (k INT)", "error 42P07, idle"),
                (
                    "WITH RECURSIVE r AS (SELECT k FROM r UNION SELECT k FROM t) SELECT * FROM r",
                    "error 42P19, idle",
                ),
                (
                    "SELECT k FROM t WHERE rank() OVER (ORDER BY k) = 1",
                    "error 42P20, idle",
                ),
                ("SELECT upper(v) OVER () FROM t", "error 42809, idle"),
                ("SELECT rank() OVER w FROM t", "error 42704, idle"),
                (
                    "SELECT sum(k) OVER (ORDER BY k ROWS -1 PRECEDING) FROM t",
                    "error 22013, idle",
                ),
                ("SELECT ntile(0) OVER () FROM t", "error 22014, idle"),
                ("SELECT nth_value(k, 0) OVER () FROM t", "error 22016, idle"),
                ("SELECT CAST(k AS money) FROM t", "error 42704, idle"),
                ("SHOW nothing", "error 42704, idle"),
                // What another has is only known at the end, and then those
                // before it are not done either.
                (
                    "INSERT INTO t VALUES (3, 'three'); INSERT INTO t VALUES (1, 'again')",
                    "INSERT 0 1, INSERT 0 1, error 23505, idle",
                ),
                (
                    "SELECT count(*) AS c FROM t",
                    "gives [c:20], (2), SELECT 1, idle",
                ),
            ],
        )
        .await;
    });
}

#[test]
fn a_long_statement_is_followed_and_a_deep_one_is_refused() {
    over(13, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        // As high as a tree may be.
        let sum = format!("SELECT k{} AS sum FROM t WHERE k = 1", " + 1".repeat(120));
        let either = vec!["k = 1"; 5000].join(" OR ");
        let either = format!("SELECT k FROM t WHERE {either}");
        let nested = format!("SELECT {}1{}", "(".repeat(50_000), ")".repeat(50_000));
        let script = [
            (&*sum, "gives [sum:23], (121), SELECT 1, idle"),
            (&*either, "gives [k:23], (1), SELECT 1, idle"),
            (&*nested, "error 54001, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_transaction_is_done_as_one_or_not_at_all() {
    over(3, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let count = "SELECT count(*) AS c FROM t";
        follow(
            &mut client,
            &[
                ("COMMIT", "note 25P01, COMMIT, idle"),
                ("SAVEPOINT a", "error 25P01, idle"),
                ("BEGIN", "BEGIN, within"),
                ("BEGIN", "note 25001, BEGIN, within"),
                ("INSERT INTO t VALUES (3, 'three')", "INSERT 0 1, within"),
                (count, "gives [c:20], (3), SELECT 1, within"),
                ("SAVEPOINT a", "SAVEPOINT, within"),
                ("DELETE FROM t", "DELETE 3, within"),
                ("SELECT 1 / 0", "error 22012, failed"),
                (count, "error 25P02, failed"),
                ("ROLLBACK TO b", "error 3B001, failed"),
                ("ROLLBACK TO a", "ROLLBACK, within"),
                (count, "gives [c:20], (3), SELECT 1, within"),
                ("RELEASE a", "RELEASE, within"),
                ("COMMIT", "COMMIT, idle"),
                (count, "gives [c:20], (3), SELECT 1, idle"),
                ("BEGIN; DELETE FROM t", "BEGIN, DELETE 3, within"),
                ("SELECT FROM WHERE", "error 42601, failed"),
                ("COMMIT", "ROLLBACK, idle"),
                (
                    "BEGIN; DELETE FROM t; ROLLBACK",
                    "BEGIN, DELETE 3, ROLLBACK, idle",
                ),
                (count, "gives [c:20], (3), SELECT 1, idle"),
            ],
        )
        .await;
    });
}

//= docs/postgresql.md#transactions
//# `CREATE TABLE`, `CREATE INDEX` and other declarations can be part of a
//# transaction, and roll back with it.
#[test]
fn tables_are_declared_in_a_transaction_with_their_rows() {
    over(14, async |server| {
        let mut client = Client::of(server).await;
        let mut other = Client::of(server).await;
        let missing = "SELECT v FROM t WHERE k = 1";
        let begun = [
            ("BEGIN", "BEGIN, within"),
            (
                "CREATE TABLE t (k INT PRIMARY KEY, v TEXT NOT NULL)",
                "CREATE TABLE, within",
            ),
            ("SAVEPOINT a", "SAVEPOINT, within"),
            ("CREATE INDEX by_v ON t (v)", "CREATE INDEX, within"),
            ("CREATE TABLE t (k INT)", "error 42P07, failed"),
            ("ROLLBACK TO a", "ROLLBACK, within"),
            ("CREATE INDEX by_v ON t (v)", "CREATE INDEX, within"),
        ];
        follow(&mut client, &begun).await;
        // The types of the parameters are those of the table that nobody else
        // knows yet.
        let insert = "INSERT INTO t VALUES ($1, $2) RETURNING k";
        let insert = Asks::default().run(insert, &[Some("1"), Some("one")]);
        let added = "parsed, bound, (1), INSERT 0 1, within";
        assert_eq!(client.told(insert.sync()).await, added);
        assert_eq!(client.sql("COMMIT").await, "COMMIT, idle");
        let found = "gives [v:25], (one), SELECT 1, idle";
        assert_eq!(other.sql(missing).await, found);
        let several = [
            (
                "CREATE TABLE u (k INT); INSERT INTO u VALUES (1); SELECT 1 / 0",
                "CREATE TABLE, INSERT 0 1, error 22012, idle",
            ),
            (
                "CREATE TABLE u (n INT); INSERT INTO u VALUES (2)",
                "CREATE TABLE, INSERT 0 1, idle",
            ),
            ("SELECT n FROM u", "gives [n:23], (2), SELECT 1, idle"),
        ];
        follow(&mut client, &several).await;
    });
}

//= docs/postgresql.md#transactions
//# A `READ ONLY` transaction reads one moment, and does not fail because of
//# other writes.
#[test]
fn a_transaction_that_only_reads_sees_one_moment() {
    over(4, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let count = "SELECT count(*) AS c FROM t";
        let two = "gives [c:20], (2), SELECT 1, within";
        let begun = [("BEGIN READ ONLY", "BEGIN, within"), (count, two)];
        follow(&mut client, &begun).await;
        let mut other = Client::of(server).await;
        let added = other.sql("INSERT INTO t VALUES (3, 'three')").await;
        assert_eq!(added, "INSERT 0 1, idle");
        follow(
            &mut client,
            &[
                (count, two),
                ("SET TRANSACTION READ ONLY", "SET, within"),
                (
                    "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
                    "SET, within",
                ),
                ("DELETE FROM t", "error 25006, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
                (count, "gives [c:20], (3), SELECT 1, idle"),
                ("BEGIN READ ONLY", "BEGIN, within"),
                (count, "gives [c:20], (3), SELECT 1, within"),
                ("SET TRANSACTION READ WRITE", "error 25001, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
                ("BEGIN READ ONLY", "BEGIN, within"),
                (
                    "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
                    "SET, within",
                ),
                ("DELETE FROM t", "error 25006, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
                ("BEGIN", "BEGIN, within"),
                (count, "gives [c:20], (3), SELECT 1, within"),
                ("SET TRANSACTION READ WRITE", "SET, within"),
                ("SET TRANSACTION READ ONLY", "error 25001, failed"),
                ("ROLLBACK", "ROLLBACK, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn a_table_is_changed_as_a_statement_says_or_told_why_not() {
    over(21, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            (
                "ALTER TABLE t ADD COLUMN n TEXT DEFAULT '7', ALTER COLUMN v DROP NOT NULL",
                "ALTER TABLE, idle",
            ),
            ("INSERT INTO t (k) VALUES (3)", "INSERT 0 1, idle"),
            (
                "ALTER TABLE t ALTER COLUMN v SET NOT NULL",
                "error 23502, idle",
            ),
            ("ALTER TABLE t ALTER n DROP DEFAULT", "ALTER TABLE, idle"),
            ("ALTER TABLE t ALTER n TYPE INT", "ALTER TABLE, idle"),
            (
                "SELECT k, v, n FROM t WHERE k = 3",
                "gives [k:23 v:25 n:23], (3 - 7), SELECT 1, idle",
            ),
            ("ALTER TABLE t ADD PRIMARY KEY (n)", "error 42P16, idle"),
            ("ALTER TABLE t ALTER k DROP NOT NULL", "error 42P16, idle"),
            (
                "ALTER TABLE t ADD CONSTRAINT one UNIQUE (n)",
                "error 23505, idle",
            ),
            (
                "ALTER TABLE t ADD CONSTRAINT one UNIQUE (v)",
                "ALTER TABLE, idle",
            ),
            (
                "ALTER TABLE t ADD CONSTRAINT one UNIQUE (k, v)",
                "error 42710, idle",
            ),
            ("ALTER TABLE t DROP CONSTRAINT two", "error 42704, idle"),
            ("DROP INDEX two", "error 42704, idle"),
            ("CREATE INDEX one ON t (n)", "error 42P07, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

//= docs/postgresql.md#transactions
//# One that lost to another fails with `40001`
#[test]
fn of_two_transactions_that_meet_one_is_refused() {
    over(5, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        fill(&mut one).await;
        let read = "SELECT v FROM t WHERE k = 1";
        for client in [&mut one, &mut other] {
            let begin = format!("BEGIN; {read}");
            let script = [
                (
                    begin.as_str(),
                    "BEGIN, gives [v:25], (one), SELECT 1, within",
                ),
                ("UPDATE t SET v = v || '!' WHERE k = 1", "UPDATE 1, within"),
            ];
            follow(client, &script).await;
        }
        assert_eq!(one.sql("COMMIT").await, "COMMIT, idle");
        assert_eq!(other.sql("COMMIT").await, "error 40001, idle");
        let told = other.sql(read).await;
        assert_eq!(told, "gives [v:25], (one!), SELECT 1, idle");
    });
}

#[test]
fn a_statement_is_prepared_once_and_run_with_values() {
    over(6, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let prepare = Asks::default()
            .parse("s", "SELECT v FROM t WHERE k = $1", &[])
            .describe("Ss");
        let given = "parsed, takes [23], gives [v:25], idle";
        assert_eq!(client.told(prepare.sync()).await, given);
        for (value, row) in [("1", "(one), SELECT 1"), ("7", "SELECT 0")] {
            let run = Asks::default()
                .bind(("", "s"), &[Some(value)])
                .execute("", 0);
            assert_eq!(client.told(run.sync()).await, format!("bound, {row}, idle"));
        }
        let again = Asks::default().parse("s", "SELECT 1", &[]);
        assert_eq!(client.told(again.sync()).await, "error 42P05, idle");
        // To tell what it gives is not to run it.
        let insert = "INSERT INTO t VALUES (8, 'eight')";
        let told = Asks::default()
            .parse("", insert, &[])
            .bind(("", ""), &[])
            .describe("P");
        let untold = "parsed, bound, gives nothing, idle";
        assert_eq!(client.told(told.sync()).await, untold);
        let count = "gives [c:20], (2), SELECT 1, idle";
        assert_eq!(client.sql("SELECT count(*) AS c FROM t").await, count);
        let closed = Asks::default().close("Ss").bind(("", "s"), &[]);
        let gone = "closed, error 26000, idle";
        assert_eq!(client.told(closed.sync()).await, gone);
    });
}

#[test]
fn a_statement_may_ask_of_the_connection_and_the_time() {
    over(17, async |server| {
        let mut client = Client::of(server).await;
        let said = [
            (
                "SELECT current_user, current_database(), current_schema() AS s",
                "gives [current_user:25 current_database:25 s:25], (me default public), \
                 SELECT 1, idle",
            ),
            (
                "SELECT pg_catalog.version() LIKE 'PostgreSQL 16.0 (Oleaph DB %' AS v",
                "gives [v:16], (t), SELECT 1, idle",
            ),
            (
                "CREATE TABLE noted (k INT PRIMARY KEY, at timestamptz NOT NULL DEFAULT now())",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO noted VALUES (1)", "INSERT 0 1, idle"),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO noted VALUES (2)", "INSERT 0 1, within"),
            ("INSERT INTO noted (k) VALUES (3)", "INSERT 0 1, within"),
            ("COMMIT", "COMMIT, idle"),
            (
                "SELECT count(DISTINCT at) AS times, min(at) > now() - interval '1 h' AS late, \
                 max(at) <= now() AS early FROM noted",
                "gives [times:20 late:16 early:16], (2 t t), SELECT 1, idle",
            ),
            (
                "ALTER TABLE noted ADD COLUMN seen timestamptz DEFAULT now()",
                "ALTER TABLE, idle",
            ),
            (
                "SELECT count(DISTINCT seen) AS times, bool_and(seen > at) AS later FROM noted",
                "gives [times:20 later:16], (1 t), SELECT 1, idle",
            ),
            (
                "ALTER TABLE noted ADD COLUMN who text NOT NULL DEFAULT CURRENT_USER",
                "ALTER TABLE, idle",
            ),
            ("INSERT INTO noted (k) VALUES (4)", "INSERT 0 1, idle"),
            (
                "UPDATE noted SET who = DEFAULT WHERE k = 1",
                "UPDATE 1, idle",
            ),
            (
                "SELECT DISTINCT who FROM noted",
                "gives [who:25], (me), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &said).await;
    });
}

#[test]
fn a_view_is_told_who_reads_it_and_when() {
    over(18, async |server| {
        let mut client = Client::of(server).await;
        let said = [
            (
                "CREATE VIEW asked AS SELECT current_user::text AS who, now() > '1960-01-01' AS late",
                "CREATE VIEW, idle",
            ),
            (
                "SELECT * FROM asked",
                "gives [who:25 late:16], (me t), SELECT 1, idle",
            ),
            (
                "CREATE VIEW again AS SELECT who FROM asked",
                "CREATE VIEW, idle",
            ),
            ("CREATE VIEW again AS SELECT 1 AS one", "error 42P07, idle"),
            ("INSERT INTO again VALUES ('x')", "error 42809, idle"),
            ("DROP VIEW asked", "error 2BP01, idle"),
            ("BEGIN", "BEGIN, within"),
            (
                "SELECT * FROM again",
                "gives [who:25], (me), SELECT 1, within",
            ),
            ("DROP VIEW asked CASCADE", "note 00000, DROP VIEW, within"),
            ("COMMIT", "COMMIT, idle"),
            ("DROP VIEW again", "error 42P01, idle"),
        ];
        follow(&mut client, &said).await;
        let read = Asks::default()
            .parse("s", "SELECT who FROM asked", &[])
            .bind(("", "s"), &[])
            .execute("", 0);
        let mut other = Client::of(server).await;
        assert_eq!(
            other
                .sql("CREATE VIEW asked AS SELECT current_user::text AS who")
                .await,
            "CREATE VIEW, idle"
        );
        let told = client.told(read.sync()).await;
        assert_eq!(told, "parsed, bound, (me), SELECT 1, idle");
    });
}

#[test]
fn a_value_is_of_the_type_that_its_place_wants() {
    over(12, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let any = Asks::default().run(
            "SELECT k FROM t WHERE v = ANY($1) ORDER BY k",
            &[Some("{two,one,none}")],
        );
        let both = "parsed, bound, (1), (2), SELECT 2, idle";
        assert_eq!(client.told(any.sync()).await, both);
        let null = Asks::default().run("SELECT $1::int4 IS NULL AS n", &[None]);
        let is_null = "parsed, bound, (t), SELECT 1, idle";
        assert_eq!(client.told(null.sync()).await, is_null);
        let kept = [
            (
                "CREATE TABLE kept (many TEXT[], long INTERVAL)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO kept VALUES ('{a,\"b c\",NULL}', '1 day 2 hours')",
                "INSERT 0 1, idle",
            ),
            (
                "SELECT many, long FROM kept",
                "gives [many:1009 long:1186], ({a,\"b c\",NULL} 1 day 02:00:00), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS c FROM kept WHERE long > '1 day' AND many = '{a,b c,NULL}'",
                "gives [c:20], (1), SELECT 1, idle",
            ),
            (
                "SELECT '2026-01-02'::date + '1 day'::interval > '2026-01-02' AS is_later, \
                 ARRAY[1, 2]::int[] AS pair",
                "gives [is_later:16 pair:1007], (t {1,2}), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &kept).await;
        // What it is only shows once there are rows.
        let vague = Asks::default()
            .parse("", "SELECT 3 AS n, $1 AS a", &[0])
            .bind(("", ""), &[Some("x")])
            .describe("P")
            .execute("", 0);
        let shown = "parsed, bound, gives [n:23 a:25], (3 x), SELECT 1, idle";
        assert_eq!(client.told(vague.sync()).await, shown);
    });
}

#[test]
fn a_column_of_no_known_type_is_told_of_once_a_query_ran() {
    over(17, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let asked = |sql: &str| {
            let asks = Asks::default().parse("", sql, &[26]);
            asks.bind(("", ""), &[Some("9")]).describe("P")
        };
        let query = asked("SELECT $1 AS a").execute("", 0);
        let told = client.told(query.sync()).await;
        assert_eq!(told, "parsed, bound, gives [a:26], (9), SELECT 1, idle");
        // One that changes rows does not run: it may never be asked to.
        let change = asked("UPDATE t SET v = 'new' WHERE k = 1 RETURNING $1 AS a");
        let untouched = "parsed, bound, gives [a:25], idle";
        assert_eq!(client.told(change.sync()).await, untouched);
        let kept = "gives [v:25], (one), SELECT 1, idle";
        assert_eq!(client.sql("SELECT v FROM t WHERE k = 1").await, kept);
        // The first parameter is 1.
        let none = Asks::default().parse("", "SELECT v FROM t WHERE k = $0", &[]);
        assert_eq!(client.told(none.sync()).await, "error 42601, idle");
    });
}

#[test]
fn rows_come_a_few_at_a_time_when_they_are_asked_for_so() {
    over(7, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let asks = Asks::default()
            .parse("", "SELECT k FROM t ORDER BY k", &[])
            .bind(("p", ""), &[])
            .execute("p", 1)
            .flush();
        client.send(asks).await;
        assert_eq!(client.until(b's').await, "parsed, bound, (1), more");
        let rest = Asks::default().execute("p", 1).execute("p", 1).sync();
        assert_eq!(client.told(rest).await, "(2), SELECT 1, SELECT 0, idle");
        let gone = Asks::default().execute("p", 1).sync();
        assert_eq!(client.told(gone).await, "error 34000, idle");
    });
}

#[test]
fn statements_that_come_together_are_done_together() {
    over(8, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let add = "INSERT INTO t VALUES ($1, $2)";
        let asks = Asks::default()
            .run(add, &[Some("3"), Some("three")])
            .run("SELECT 1 / 0", &[])
            .run(add, &[Some("4"), Some("four")])
            .sync()
            .run(add, &[Some("5"), Some("five")])
            .run("SELECT count(*) FROM t", &[])
            .sync();
        let failed = "parsed, bound, INSERT 0 1, parsed, bound, error 22012, idle";
        assert_eq!(client.told(asks).await, failed);
        let done = "parsed, bound, INSERT 0 1, parsed, bound, (3), SELECT 1, idle";
        assert_eq!(client.until(b'Z').await, done);
        // One that comes alone is done before anything is told of it, but
        // several are only done at the end.
        let again = [Some("5"), Some("again")];
        let alone = Asks::default().run(add, &again).sync();
        let refused = "parsed, bound, error 23505, idle";
        assert_eq!(client.told(alone).await, refused);
        let nothing = Asks::default().run("", &[]).sync();
        assert_eq!(client.told(nothing).await, "parsed, bound, empty, idle");
        // A table is declared after what came before it, and a transaction
        // may begin after it has.
        let declare = "CREATE TABLE u (k INT PRIMARY KEY)";
        let both = Asks::default()
            .run(add, &[Some("6"), Some("six")])
            .run(declare, &[]);
        let made = "parsed, bound, INSERT 0 1, parsed, bound, CREATE TABLE, idle";
        assert_eq!(client.told(both.sync()).await, made);
        let begun = Asks::default()
            .run(add, &[Some("7"), Some("seven")])
            .run("BEGIN", &[]);
        let within = "parsed, bound, INSERT 0 1, parsed, bound, BEGIN, within";
        assert_eq!(client.told(begun.sync()).await, within);
        let undone = [
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT count(*) AS c FROM t",
                "gives [c:20], (4), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &undone).await;
        let several = Asks::default().run("SELECT 1", &[]).run(add, &again);
        let late = "parsed, bound, (1), SELECT 1, parsed, bound, INSERT 0 1, error 23505, idle";
        assert_eq!(client.told(several.sync()).await, late);
    });
}

#[test]
fn a_connection_begins_as_it_is_asked_to() {
    over(9, async |server| {
        let mut client = Client::dialed(server);
        for code in [80_877_103, 80_877_104] {
            client.first(code, &[]).await;
            assert_eq!(client.byte().await, b'N', "nothing is encrypted");
        }
        let settings = [
            ("user", "me"),
            ("database", "default"),
            ("application_name", "test"),
            ("_pq_.some", "on"),
        ];
        let told = client.begin(2, &settings).await;
        assert!(
            told.starts_with("only 3.0 without _pq_.some, welcome, "),
            "{told}"
        );
        assert!(told.contains("application_name = test"), "{told}");
        assert!(told.ends_with("idle"), "{told}");
        for (minor, setting) in [(2, "application_name"), (0, "_pq_.some")] {
            let mut either = Client::dialed(server);
            let answered = either.begin(minor, &[("user", "me"), (setting, "x")]).await;
            assert!(answered.starts_with("only 3.0 without "), "{answered}");
        }
        let mut lost = Client::dialed(server);
        let elsewhere = [("user", "me"), ("database", "no")];
        assert_eq!(lost.begin(0, &elsewhere).await, "error 3D000, left");
        let mut old = Client::dialed(server);
        old.first(2 << 16, &[]).await;
        assert_eq!(old.until(b'Z').await, "error 08P01, left");
    });
}

//= docs/postgresql.md#settings
//# `SET LOCAL` and `set_config(…, true)` last until the transaction ends
//= docs/postgresql.md#settings
//# `SET` is undone with the transaction or the savepoint that is rolled back
#[test]
fn what_a_transaction_sets_is_set_as_it_is_done() {
    over(184, async |server| {
        let mut client = Client::of(server).await;
        let shows = |name: &str, value: &str| format!("gives [{name}:25], ({value}), SHOW, idle");
        let script = [
            ("SET app.who = 'nobody'", "SET, idle".to_owned()),
            (
                "BEGIN; SET LOCAL app.who = 'me'; SET LOCAL TimeZone = 'Asia/Tokyo'",
                "BEGIN, SET, SET, TimeZone = Asia/Tokyo, within".to_owned(),
            ),
            (
                "SHOW app.who",
                "gives [app.who:25], (me), SHOW, within".to_owned(),
            ),
            ("COMMIT", "COMMIT, TimeZone = UTC, idle".to_owned()),
            ("SHOW app.who", shows("app.who", "nobody")),
            ("SHOW timezone", shows("timezone", "UTC")),
            (
                "BEGIN; SET app.who = 'x'; SAVEPOINT s; SET app.who = 'y'; ROLLBACK TO s; COMMIT",
                "BEGIN, SET, SAVEPOINT, SET, ROLLBACK, COMMIT, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "x")),
            (
                "BEGIN; SET app.who = 'z'; ROLLBACK",
                "BEGIN, SET, ROLLBACK, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "x")),
            (
                "SET app.who = 'z'; SELECT 1 / 0",
                "SET, error 22012, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "x")),
            (
                "SET LOCAL app.who = 'z'",
                "note 25P01, SET, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "x")),
            (
                "BEGIN; SELECT set_config('app.who', 'z', true); END",
                "BEGIN, gives [set_config:25], (z), SELECT 1, COMMIT, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "x")),
            (
                "DO $$ BEGIN SET app.who = 'a'; \
                 BEGIN SET app.who = 'b'; RAISE EXCEPTION 'no'; \
                 EXCEPTION WHEN OTHERS THEN SET app.other = 'c'; END; END $$",
                "DO, idle".to_owned(),
            ),
            ("SHOW app.who", shows("app.who", "a")),
            ("SHOW app.other", shows("app.other", "c")),
        ];
        for (asked, expected) in script {
            assert_eq!(client.sql(asked).await, expected, "{asked}");
        }
        let given = "SELECT set_config('app.who', $1, $2)";
        for (local, left) in [("t", "a"), ("f", "q")] {
            let _begun = client.sql("BEGIN").await;
            let set = Asks::default().run(given, &[Some("q"), Some(local)]).sync();
            let _done = client.told(set).await;
            let _ended = client.sql("COMMIT").await;
            assert_eq!(client.sql("SHOW app.who").await, shows("app.who", left));
        }
    });
}

#[test]
fn what_is_set_is_told_of() {
    over(18, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "SET application_name = 'here'",
                "SET, application_name = here, idle",
            ),
            ("SET search_path = public", "SET, idle"),
            ("SET nothing.known = 1", "SET, idle"),
            ("SET work_mem = 1", "note 00000, SET, idle"),
            ("SET nothing = 1", "error 42704, idle"),
            ("SET a.\"b c\" = 1", "error 42602, idle"),
            (
                "SHOW search_path",
                "gives [search_path:25], (public), SHOW, idle",
            ),
            ("RESET application_name", "RESET, application_name = , idle"),
            ("SET datestyle = 'German'", "error 22023, idle"),
            ("BEGIN; SELECT 1 / 0", "BEGIN, error 22012, failed"),
            ("SET search_path = other", "error 25P02, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_connection_that_makes_no_sense_ends() {
    over(10, async |server| {
        let mut client = Client::of(server).await;
        let told = client
            .told(Asks::default().query("SELECT 1 AS a").garbage())
            .await;
        assert_eq!(told, "gives [a:23], (1), SELECT 1, idle");
        assert_eq!(client.until(b'Z').await, "error 08P01, left");
    });
}

#[test]
fn what_takes_too_long_is_stopped_by_another_connection() {
    over(11, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        assert_eq!(
            client.sql("CREATE SEQUENCE s").await,
            "CREATE SEQUENCE, idle"
        );
        // It waits for the replicas to keep the number, so it still runs when
        // it is stopped.
        let long = Asks::default().query("SELECT nextval('s')");
        client.send(long).await;
        let mut other = Client::dialed(server);
        other.cancel(client.key()).await;
        assert_eq!(client.until(b'Z').await, "error 57014, idle");
        // Nothing runs, so there is nothing to stop.
        let mut late = Client::dialed(server);
        late.cancel(client.key()).await;
        let told = client.sql("SELECT count(*) AS c FROM t").await;
        assert_eq!(told, "gives [c:20], (2), SELECT 1, idle");
    });
}

#[test]
fn what_a_client_that_left_asked_for_is_read_no_further() {
    SimRuntime::with_seed(12).block_on(async {
        let (near, far) = tokio::io::duplex(1 << 10);
        let load = Load::within(&Store::of(1 << 20), None);
        let mut line = Line::new(near, (load, Amid::default()));
        let running = Arc::new(Running::default());
        let key = Key {
            process: 1,
            secret: 1,
        };
        let entry = running.enter(key);
        let endless = entry.unless_stopped(pending::<Result<(), Refusal>>());
        drop(far);
        let ended = tokio::select! {
            ended = endless => ended,
            never = gone(&mut line, entry.leaving()) => match never {},
        };
        assert!(ended.is_err(), "{ended:?}");
    });
}

#[test]
fn a_connection_sees_itself_among_what_is_going_on() {
    over(97, async |server| {
        let mut client = Client::of(server).await;
        let key = client.key().first_chunk().copied().unwrap();
        let number = i32::from_be_bytes(key);
        assert!(number >= 0, "{number}");
        let own = format!("gives [pid:23], ({number}), SELECT 1, idle");
        assert_eq!(client.sql("SELECT pg_backend_pid() AS pid").await, own);
        assert_eq!(client.sql("SELECT pid FROM pg_stat_activity").await, own);
        let being = [
            (
                "SELECT inet_client_addr() AS c, inet_client_port() AS cp, \
                 inet_server_addr() AS s, inet_server_port() AS sp",
                "gives [c:869 cp:23 s:869 sp:23], (192.0.2.7 4000 192.0.2.1 5432), SELECT 1, idle",
            ),
            (
                "SET application_name = 'shop'",
                "SET, application_name = shop, idle",
            ),
            (
                "SELECT datname, usename, application_name AS app, client_addr AS at, \
                 client_port AS port, state, backend_type AS kind, query LIKE 'SELECT datn%' AS q \
                 FROM pg_stat_activity",
                "gives [datname:19 usename:19 app:25 at:869 port:23 state:25 kind:25 q:16], \
                 (default me shop 192.0.2.7 4000 active client backend t), SELECT 1, idle",
            ),
            ("BEGIN", "BEGIN, within"),
        ];
        let _other = Client::of(server).await;
        SimRuntime::sleep(Duration::from_secs(1)).await;
        follow(&mut client, &being).await;
        SimRuntime::sleep(Duration::from_secs(1)).await;
        let script = [
            (
                "SELECT backend_start < xact_start AS a, xact_start < query_start AS b, \
                 state_change = query_start AS c FROM pg_stat_activity",
                "gives [a:16 b:16 c:16], (t t t), SELECT 1, within",
            ),
            ("COMMIT", "COMMIT, idle"),
            (
                "SELECT xact_start = query_start AS a FROM pg_stat_activity",
                "gives [a:16], (t), SELECT 1, idle",
            ),
            // Nobody hears of others.
            (
                "SELECT count(*) AS c FROM pg_stat_activity WHERE pid <> pg_backend_pid()",
                "gives [c:20], (0), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

/// Asks each of the queries, which come to the rows beside them, as in
/// `PostgreSQL` 16.
async fn come_to(client: &mut Client, all: &[(&str, &str)]) {
    for (sql, rows) in all {
        let told = client.sql(sql).await;
        let (_, told) = told.split_once("], ").unwrap_or(("", &told));
        let (told, _) = told.rsplit_once(", SELECT ").unwrap_or((told, ""));
        assert_eq!(told, *rows, "{sql}");
    }
}

/// A table of moments, in a session whose clocks are those of New York.
async fn of_new_york(client: &mut Client) {
    for sql in [
        "SET TimeZone = 'america/new_york'",
        "CREATE TABLE z (k INT PRIMARY KEY, at timestamptz, day date, seen timestamp, \
         many timestamptz[])",
        "CREATE INDEX z_at ON z (at)",
        "INSERT INTO z VALUES (1, '2026-01-01 03:00Z', '2026-01-01', '2026-01-01 05:00', \
         '{2026-03-08 02:30,2026-07-01 00:00Z}')",
        "INSERT INTO z (k, at) \
         VALUES (2, '2026-01-01'), (3, '2026-07-01 12:00'), (4, DATE '2026-03-09')",
        "UPDATE z SET seen = at, day = at WHERE k = 3",
        "INSERT INTO z (k, at) SELECT 5, day FROM z WHERE k = 1",
    ] {
        let told = client.sql(sql).await;
        assert!(
            told.ends_with(", idle") && !told.contains("error"),
            "{sql}: {told}"
        );
    }
}

//= docs/postgresql.md#time
//# `SET TimeZone = 'Asia/Tokyo'` changes how a connection shows and reads
//# `timestamptz`.
#[test]
fn moments_are_told_by_the_clocks_of_the_zone_that_is_set() {
    over(19, async |server| {
        let mut client = Client::of(server).await;
        of_new_york(&mut client).await;
        let all = [
            (
                "SELECT k, at, day, seen, many FROM z WHERE k IN (1, 3) ORDER BY k",
                "(1 2025-12-31 22:00:00-05 2026-01-01 2026-01-01 05:00:00 \
                 {\"2026-03-08 03:30:00-04\",\"2026-06-30 20:00:00-04\"}), \
                 (3 2026-07-01 12:00:00-04 2026-07-01 2026-07-01 12:00:00 -)",
            ),
            (
                "SELECT date_trunc('month', at) AS m, extract(hour FROM at) AS h, \
                 to_char(at, 'HH24:MI TZ') AS c, at + interval '1 month' AS l FROM z WHERE k = 1",
                "(2025-12-01 00:00:00-05 22 22:00 EST 2026-01-31 22:00:00-05)",
            ),
            (
                "SELECT at AT TIME ZONE 'Asia/Tokyo' AS t, at::text AS s, 'at ' || at AS c, \
                 to_json(at) AS j FROM z WHERE k = 1",
                "(2026-01-01 12:00:00 2025-12-31 22:00:00-05 at 2025-12-31 22:00:00-05 \
                 \"2025-12-31T22:00:00-05:00\")",
            ),
            (
                "SELECT string_agg(at::text, ' ' ORDER BY k) AS s, \
                 array_agg(at ORDER BY k)::text AS a FROM z WHERE k < 3",
                "(2025-12-31 22:00:00-05 2026-01-01 00:00:00-05 \
                 {\"2025-12-31 22:00:00-05\",\"2026-01-01 00:00:00-05\"})",
            ),
            (
                "SELECT concat(at, '!') AS c, format('%s', at) AS f, greatest(at, seen) AS g, \
                 coalesce(at, now()) AS o, CASE WHEN k = 1 THEN at END AS e FROM z WHERE k = 1",
                "(2025-12-31 22:00:00-05! 2025-12-31 22:00:00-05 2026-01-01 05:00:00-05 \
                 2025-12-31 22:00:00-05 2025-12-31 22:00:00-05)",
            ),
            (
                "SELECT age(at, '2025-12-01') AS a, at - timestamp '2025-12-31' AS b, \
                 at::time AS c, at::timetz AS e, date_part('day', at) AS f FROM z WHERE k = 1",
                "(30 days 22:00:00 22:00:00 22:00:00 22:00:00-05 31)",
            ),
            (
                "SELECT d FROM generate_series(date '2026-03-08', '2026-03-09', '1 day') AS d",
                "(2026-03-08 00:00:00-05), (2026-03-09 00:00:00-04)",
            ),
            (
                "SELECT CURRENT_DATE = now()::date AS d, LOCALTIMESTAMP = now()::timestamp AS l, \
                 CURRENT_TIME = now()::timetz AS t, now()::text LIKE '%-0_' AS z",
                "(t t t t)",
            ),
        ];
        come_to(&mut client, &all).await;
    });
}

//= docs/postgresql.md#time
//# `SET TimeZone = 'Asia/Tokyo'` changes how a connection shows and reads
//# `timestamptz`.
#[test]
fn moments_are_found_by_the_clocks_of_the_zone_that_is_set() {
    over(20, async |server| {
        let mut client = Client::of(server).await;
        of_new_york(&mut client).await;
        let all = [
            (
                "SELECT k FROM z WHERE at = '2026-01-01' ORDER BY k",
                "(2), (5)",
            ),
            (
                "SELECT k FROM z WHERE at = DATE '2026-01-01' ORDER BY k",
                "(2), (5)",
            ),
            (
                "SELECT k FROM z WHERE at >= timestamp '2026-03-09 00:00' ORDER BY k",
                "(3), (4)",
            ),
            (
                "SELECT z.k FROM z JOIN z y ON z.at = y.day WHERE y.k = 1 ORDER BY 1",
                "(2), (5)",
            ),
            (
                "SELECT k FROM z WHERE at BETWEEN '2025-12-31 22:00' AND '2025-12-31 22:00' \
                 OR at IN ('2026-01-01', '2026-07-01 12:00-04') ORDER BY k",
                "(1), (2), (3), (5)",
            ),
            (
                "SELECT at::date AS d, count(*) AS n FROM z GROUP BY at::date ORDER BY 1",
                "(2025-12-31 1), (2026-01-01 2), (2026-03-09 1), (2026-07-01 1)",
            ),
            (
                "SELECT max(at) AS m, min(at)::date AS d FROM z",
                "(2026-07-01 12:00:00-04 2025-12-31)",
            ),
            ("SHOW TimeZone", "(America/New_York), SHOW, idle"),
        ];
        come_to(&mut client, &all).await;
        // Nothing but how it is told changes with the clocks.
        for (set, told) in [
            ("SET TIME ZONE 9", "(2026-01-01 12:00:00+09 2026-01-01)"),
            ("RESET TimeZone", "(2026-01-01 03:00:00+00 2026-01-01)"),
        ] {
            let _set = client.sql(set).await;
            let ask = "SELECT at, at::date AS d FROM z WHERE at = '2026-01-01 03:00Z'";
            come_to(&mut client, &[(ask, told)]).await;
        }
    });
}

#[test]
fn intervals_are_told_in_the_style_that_is_set() {
    over(147, async |server| {
        let mut client = Client::of(server).await;
        let set = client.sql("SET intervalstyle = iso_8601").await;
        assert_eq!(set, "SET, IntervalStyle = iso_8601, idle");
        let of = "SELECT v, v::text AS t, 'in ' || v AS c, to_json(v) AS j, ARRAY[v, NULL] AS a, \
                  now() + v > now() AS l FROM (SELECT INTERVAL '-1 mon 1 day 02:00') AS i (v)";
        for (to, told) in [
            (
                "SHOW IntervalStyle",
                "(P-1M1DT2H P-1M1DT2H in P-1M1DT2H \"P-1M1DT2H\" {P-1M1DT2H,NULL} f)",
            ),
            (
                "SET IntervalStyle = sql_standard",
                "(-0-1 +1 +2:00:00 -0-1 +1 +2:00:00 in -0-1 +1 +2:00:00 \"-0-1 +1 +2:00:00\" \
                 {\"-0-1 +1 +2:00:00\",NULL} f)",
            ),
            (
                "RESET IntervalStyle",
                "(-1 mons +1 day 02:00:00 -1 mons +1 day 02:00:00 in -1 mons +1 day 02:00:00 \
                 \"-1 mons +1 day 02:00:00\" {\"-1 mons +1 day 02:00:00\",NULL} f)",
            ),
        ] {
            let _set = client.sql(to).await;
            come_to(&mut client, &[(of, told)]).await;
        }
        let wrong = client.sql("SET IntervalStyle = short").await;
        assert_eq!(wrong, "error 22023, idle");
    });
}

#[test]
fn a_time_has_as_many_digits_of_a_second_as_its_column() {
    over(148, async |server| {
        let mut client = Client::of(server).await;
        for sql in [
            "CREATE TABLE z (k INT PRIMARY KEY, at timestamp(3), of time(0) with time zone, \
             made timestamptz(6) DEFAULT CURRENT_TIMESTAMP(6))",
            "INSERT INTO z VALUES (1, '2026-01-02 03:04:05.6785', '10:20:30.5+09')",
            "INSERT INTO z (k, at) SELECT 2, at + interval '700 us' FROM z",
        ] {
            let told = client.sql(sql).await;
            assert!(!told.contains("error"), "{sql}: {told}");
        }
        let all = [
            (
                "SELECT k, at, of FROM z ORDER BY k",
                "(1 2026-01-02 03:04:05.679 10:20:31+09), (2 2026-01-02 03:04:05.68 -)",
            ),
            // The text is not cut to what the column keeps.
            (
                "SELECT k FROM z WHERE at > '2026-01-02 03:04:05.6785' ORDER BY k",
                "(1), (2)",
            ),
            (
                "SELECT k FROM z WHERE at > '2026-01-02 03:04:05.6792' ORDER BY k",
                "(2)",
            ),
            (
                "SELECT format_type(atttypid, atttypmod) AS f FROM pg_attribute \
                 WHERE attrelid = 'z'::regclass AND attnum > 1 ORDER BY attnum",
                "(timestamp(3) without time zone), (time(0) with time zone), \
                 (timestamp(6) with time zone)",
            ),
            (
                "SELECT datetime_precision AS d FROM information_schema.columns \
                 WHERE table_name = 'z' AND column_name IN ('at', 'of') ORDER BY 1",
                "(0), (3)",
            ),
        ];
        come_to(&mut client, &all).await;
        let less = client
            .sql("ALTER TABLE z ALTER COLUMN at TYPE timestamp(1)")
            .await;
        assert_eq!(less, "ALTER TABLE, idle");
        let kept = "(2026-01-02 03:04:05.7), (2026-01-02 03:04:05.7)";
        come_to(&mut client, &[("SELECT at FROM z ORDER BY k", kept)]).await;
    });
}

#[test]
fn what_is_missing_is_told_of_without_its_quotes() {
    over(149, async |server| {
        let mut client = Client::of(server).await;
        for (sql, said) in [
            (
                "SELECT '\"teams\"'::regclass",
                "relation \"teams\" does not exist",
            ),
            (
                "SELECT '\"x\".\"Teams\"'::regclass",
                "relation \"x.Teams\" does not exist",
            ),
        ] {
            let fields = client.fields(sql).await;
            assert!(fields.contains(&format!("M {said}")), "{sql}: {fields:?}");
        }
    });
}

#[test]
fn a_transaction_follows_another() {
    over(150, async |server| {
        let mut client = Client::of(server).await;
        for (sql, told) in [
            ("COMMIT AND CHAIN", "error 25P01, idle"),
            ("ROLLBACK AND CHAIN", "error 25P01, idle"),
            ("CREATE TABLE z (k INT PRIMARY KEY)", "CREATE TABLE, idle"),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO z VALUES (1)", "INSERT 0 1, within"),
            ("COMMIT AND CHAIN", "COMMIT, within"),
            ("INSERT INTO z VALUES (2)", "INSERT 0 1, within"),
            ("ROLLBACK AND CHAIN", "ROLLBACK, within"),
            ("INSERT INTO z VALUES (1)", "error 23505, failed"),
            ("COMMIT AND CHAIN", "ROLLBACK, within"),
            ("INSERT INTO z VALUES (3)", "INSERT 0 1, within"),
            ("END", "COMMIT, idle"),
            (
                "SELECT k FROM z ORDER BY k",
                "gives [k:23], (1), (3), SELECT 2, idle",
            ),
            // It may do what the one before it might.
            ("BEGIN READ ONLY", "BEGIN, within"),
            ("COMMIT AND CHAIN", "COMMIT, within"),
            (
                "SELECT count(*) AS n FROM z",
                "gives [n:20], (2), SELECT 1, within",
            ),
            ("ROLLBACK AND CHAIN", "ROLLBACK, within"),
            ("INSERT INTO z VALUES (4)", "error 25006, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ] {
            assert_eq!(client.sql(sql).await, told, "{sql}");
        }
    });
}

#[test]
fn a_parameter_beside_what_may_be_missing_is_a_number() {
    over(151, async |server| {
        let mut client = Client::of(server).await;
        for sql in [
            "CREATE TABLE z (k INT PRIMARY KEY, n INT)",
            "INSERT INTO z VALUES (1, NULL)",
        ] {
            let told = client.sql(sql).await;
            assert!(!told.contains("error"), "{sql}: {told}");
        }
        let more = "UPDATE z SET n = COALESCE(z.n, 0) + $1 WHERE k = $2 RETURNING n";
        let asks = Asks::default().run(more, &[Some("7"), Some("1")]).sync();
        let told = client.told(asks).await;
        assert!(told.contains("(7)"), "{told}");
    });
}
