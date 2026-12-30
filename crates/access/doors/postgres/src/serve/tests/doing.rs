//! What `DO` does, as clients are told.

use super::client::{Asks, Client, over};
use super::{fill, follow};

#[test]
fn what_is_there_already_is_not_made_again() {
    over(131, async |server| {
        let mut client = Client::of(server).await;
        // As ORMs say it.
        let made = "DO $$ BEGIN CREATE TYPE \"mood\" AS ENUM ('ok', 'no'); \
                    EXCEPTION WHEN duplicate_object THEN null; END $$";
        let table = "DO 'BEGIN IF NOT EXISTS (SELECT 1 FROM pg_class WHERE relname = ''t'') \
                     THEN CREATE TABLE t (m mood); INSERT INTO t VALUES (''ok''); END IF; END'";
        follow(
            &mut client,
            &[
                (made, "DO, idle"),
                (made, "DO, idle"),
                (table, "DO, idle"),
                (table, "DO, idle"),
                (
                    "SELECT m FROM t",
                    "gives [m:134217729], (ok), SELECT 1, idle",
                ),
                (
                    "CREATE EXTENSION IF NOT EXISTS \"uuid-ossp\"",
                    "CREATE EXTENSION, idle",
                ),
                ("CREATE EXTENSION postgis", "error 0A000, idle"),
            ],
        )
        .await;
        let asked = Asks::default().run(made, &[]).sync();
        let told = client.told(asked).await;
        assert!(told.ends_with("DO, idle"), "{told}");
    });
}

#[test]
fn what_failed_is_undone_and_nothing_else() {
    over(132, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let count = "SELECT string_agg(v, ' ' ORDER BY k) FROM t";
        let held = |text: &str| format!("gives [string_agg:25], ({text}), SELECT 1, idle");
        for (body, told, after) in [
            // The steps of the block that failed, and none before it.
            (
                "INSERT INTO t VALUES (3, 'three'); \
                 BEGIN INSERT INTO t VALUES (4, 'four'); INSERT INTO t VALUES (1, 'uno'); \
                 EXCEPTION WHEN division_by_zero THEN DELETE FROM t; \
                 WHEN unique_violation THEN INSERT INTO t VALUES (5, 'five'); END; \
                 UPDATE t SET v = 'III' WHERE k = 3;",
                "DO, idle",
                "one two III five",
            ),
            // No handler is for it: all of it.
            (
                "DELETE FROM t; \
                 BEGIN INSERT INTO t VALUES (6, NULL); \
                 EXCEPTION WHEN unique_violation THEN NULL; END;",
                "error 23502, idle",
                "one two III five",
            ),
            (
                "DELETE FROM t WHERE k = 5; PERFORM 1 / 0;",
                "error 22012, idle",
                "one two III five",
            ),
            // One that failed is over, and so is one that did not.
            (
                "BEGIN DELETE FROM t WHERE k = 5; EXCEPTION WHEN OTHERS THEN NULL; END; \
                 BEGIN PERFORM 1 / 0; EXCEPTION WHEN OTHERS THEN NULL; END;",
                "DO, idle",
                "one two III",
            ),
        ] {
            assert_eq!(
                client.sql(&format!("DO $$ BEGIN {body} END $$")).await,
                told,
                "{body}"
            );
            assert_eq!(client.sql(count).await, held(after), "{body}");
        }
    });
}

#[test]
fn it_goes_with_the_transaction_that_it_is_in() {
    over(133, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let doubled = "DO $$ BEGIN INSERT INTO t VALUES (1, 'uno'); \
                       EXCEPTION WHEN unique_violation THEN INSERT INTO t VALUES (3, 'three'); \
                       END $$";
        let count = "SELECT count(*) FROM t";
        follow(
            &mut client,
            &[
                ("BEGIN; SAVEPOINT a", "BEGIN, SAVEPOINT, within"),
                (doubled, "DO, within"),
                (count, "gives [count:20], (3), SELECT 1, within"),
                ("ROLLBACK TO a", "ROLLBACK, within"),
                (count, "gives [count:20], (2), SELECT 1, within"),
                ("DO 'BEGIN PERFORM 1 / 0; END'", "error 22012, failed"),
                ("DO 'BEGIN END'", "error 25P02, failed"),
                ("ROLLBACK TO a; COMMIT", "ROLLBACK, COMMIT, idle"),
                (&format!("{doubled}; SELECT 1 / 0"), "DO, error 22012, idle"),
                (count, "gives [count:20], (2), SELECT 1, idle"),
            ],
        )
        .await;
    });
}

#[test]
fn it_says_what_is_raised() {
    over(134, async |server| {
        let mut client = Client::of(server).await;
        for (body, told) in [
            (
                "RAISE NOTICE '% of %', 1, NULL; RAISE INFO 'i'; RAISE LOG 'l'; RAISE DEBUG 'd'; \
                 RAISE WARNING 'w';",
                "note 00000, note 00000, note 01000, DO, idle",
            ),
            ("RAISE 'no';", "error P0001, idle"),
            (
                "BEGIN RAISE EXCEPTION 'no'; \
                 EXCEPTION WHEN raise_exception THEN RAISE NOTICE 'yes'; END;",
                "note 00000, DO, idle",
            ),
            (
                "IF NULL THEN RAISE NOTICE 'a'; ELSIF 1 = 1 THEN RAISE NOTICE 'b'; \
                 ELSE RAISE NOTICE 'c'; END IF;",
                "note 00000, DO, idle",
            ),
            (
                "IF false THEN RAISE NOTICE 'a'; ELSE EXECUTE 'CREATE TABLE ' || 'u (a int); \
                 DROP TABLE u'; RAISE NOTICE 'c'; END IF;",
                "note 00000, DO, idle",
            ),
            ("IF 1 THEN NULL; END IF;", "error 42804, idle"),
            ("EXECUTE NULL;", "error 22004, idle"),
        ] {
            let block = format!("DO $$ BEGIN {body} END $$");
            assert_eq!(client.sql(&block).await, told, "{body}");
        }
        let said = "DO $$ BEGIN RAISE NOTICE '% of %', 1, NULL; RAISE INFO 'i'; RAISE WARNING 'w'; \
                    RAISE 'no'; END $$";
        let fields = [
            "V NOTICE",
            "M 1 of <NULL>",
            "V INFO",
            "M i",
            "V WARNING",
            "M w",
            "M no",
        ];
        assert_eq!(client.fields(said).await, fields);
    });
}

#[test]
fn it_leaves_the_connection_as_it_is() {
    over(135, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for step in [
            "COMMIT",
            "SAVEPOINT a",
            "PREPARE p AS SELECT 1",
            "DECLARE_",
            "DO 'BEGIN END'",
            "EXPLAIN SELECT 1",
            "COPY t TO STDOUT",
            "DISCARD ALL",
        ] {
            let told = client.sql(&format!("DO $$ BEGIN {step}; END $$")).await;
            let code = if step == "DECLARE_" { "42601" } else { "0A000" };
            assert_eq!(told, format!("error {code}, idle"), "{step}");
        }
        follow(
            &mut client,
            &[
                (
                    "DO $$ BEGIN WHEN no_such THEN NULL; END $$",
                    "error 42601, idle",
                ),
                (
                    "DO $$ BEGIN EXCEPTION WHEN no_such THEN NULL; END $$",
                    "error 42704, idle",
                ),
                (
                    "DO $$ BEGIN SET application_name = a; NOTIFY c; END $$",
                    "application_name = a, DO, idle",
                ),
                (
                    "SHOW application_name",
                    "gives [application_name:25], (a), SHOW, idle",
                ),
            ],
        )
        .await;
    });
}
