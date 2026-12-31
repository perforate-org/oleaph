//! Rows that are kept for a client to go over.

use super::client::{Asks, Client, over};
use super::{fill, follow};

const FIVE: &str = "DECLARE c SCROLL CURSOR FOR SELECT x FROM generate_series(1, 5) x";

#[test]
fn a_cursor_goes_over_its_rows_both_ways() {
    over(92, async |server| {
        let mut client = Client::of(server).await;
        assert_eq!(client.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(client.sql(FIVE).await, "DECLARE CURSOR, within");
        // As PostgreSQL 16 answered them, one after another.
        for (motion, rows) in [
            ("", &[1][..]),
            ("2", &[2, 3]),
            ("0", &[3]),
            ("BACKWARD 1", &[2]),
            ("FORWARD ALL", &[3, 4, 5]),
            ("0", &[]),
            ("NEXT", &[]),
            ("PRIOR", &[5]),
            ("BACKWARD ALL", &[4, 3, 2, 1]),
            ("-1", &[]),
            ("5", &[1, 2, 3, 4, 5]),
            ("0", &[5]),
            ("NEXT", &[]),
            ("BACKWARD 2", &[5, 4]),
            ("LAST", &[5]),
            ("FIRST", &[1]),
            ("ABSOLUTE 3", &[3]),
            ("ABSOLUTE -2", &[4]),
            ("ABSOLUTE -9", &[]),
            ("RELATIVE 2", &[2]),
            ("RELATIVE -1", &[1]),
            ("ABSOLUTE 9", &[]),
            ("RELATIVE -1", &[5]),
            ("ABSOLUTE 0", &[]),
            ("RELATIVE 0", &[]),
        ] {
            let told = client.sql(&format!("FETCH {motion} FROM c")).await;
            let sent = rows
                .iter()
                .fold(String::new(), |sent, row| format!("{sent}({row}), "));
            let count = rows.len();
            let wanted = format!("gives [x:23], {sent}FETCH {count}, within");
            assert_eq!(told, wanted, "{motion}");
        }
        for (motion, count) in [
            ("2", 2),
            ("ALL", 3),
            ("BACKWARD ALL", 5),
            ("ABSOLUTE 4", 1),
            ("0", 1),
            ("BACKWARD 9", 3),
        ] {
            let told = client.sql(&format!("MOVE {motion} FROM c")).await;
            assert_eq!(told, format!("MOVE {count}, within"), "{motion}");
        }
        assert_eq!(client.sql("CLOSE c").await, "CLOSE CURSOR, within");
        assert_eq!(client.sql("MOVE c").await, "error 34000, failed");
    });
}

#[test]
fn a_cursor_is_there_as_long_as_its_transaction_or_as_it_is_held() {
    over(93, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            ("DECLARE c CURSOR FOR SELECT 1", "error 25P01, idle"),
            ("FETCH c", "error 34000, idle"),
            ("CLOSE c", "error 34000, idle"),
            (
                "DECLARE h CURSOR WITH HOLD FOR SELECT k FROM t ORDER BY k",
                "DECLARE CURSOR, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            ("DELETE FROM t", "DELETE 2, within"),
            // It has the rows that there were.
            ("FETCH h", "gives [k:23], (1), FETCH 1, within"),
            ("DECLARE h CURSOR FOR SELECT 1", "error 42P03, failed"),
            ("FETCH h", "error 25P02, failed"),
            ("CLOSE h", "error 25P02, failed"),
            ("CLOSE ALL", "error 25P02, failed"),
            (
                "DECLARE g CURSOR WITH HOLD FOR SELECT 1",
                "error 25P02, failed",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            ("FETCH h", "gives [k:23], (2), FETCH 1, idle"),
            // One that did not come to hold is gone with what else was done.
            (
                "BEGIN; DECLARE g CURSOR WITH HOLD FOR SELECT 1; ROLLBACK",
                "BEGIN, DECLARE CURSOR, ROLLBACK, idle",
            ),
            ("FETCH g", "error 34000, idle"),
            (
                "BEGIN; DECLARE g CURSOR WITH HOLD FOR SELECT 1 AS a; \
                 DECLARE f CURSOR FOR SELECT 1; COMMIT; FETCH g; FETCH f",
                "BEGIN, DECLARE CURSOR, DECLARE CURSOR, COMMIT, \
                 gives [a:23], (1), FETCH 1, error 34000, idle",
            ),
            ("MOVE LAST FROM g", "MOVE 1, idle"),
            ("CLOSE ALL", "CLOSE CURSOR ALL, idle"),
            ("FETCH g", "error 34000, idle"),
            (
                "BEGIN; DECLARE g CURSOR WITH HOLD FOR SELECT 1",
                "BEGIN, DECLARE CURSOR, within",
            ),
            ("SELECT 1 / 0", "error 22012, failed"),
            ("COMMIT", "ROLLBACK, idle"),
            ("FETCH g", "error 34000, idle"),
            (
                "DECLARE g CURSOR WITH HOLD FOR SELECT 1; SELECT 1 / 0",
                "DECLARE CURSOR, error 22012, idle",
            ),
            ("FETCH g", "error 34000, idle"),
            (
                "DECLARE g CURSOR WITH HOLD FOR DELETE FROM t",
                "error 42601, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_cursor_goes_with_the_savepoint_that_it_was_declared_after() {
    over(94, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "BEGIN; DECLARE a CURSOR FOR SELECT 1 AS a; SAVEPOINT s; \
                 DECLARE b CURSOR FOR SELECT 2 AS b; SAVEPOINT t; \
                 DECLARE c CURSOR FOR SELECT 3 AS c",
                "BEGIN, DECLARE CURSOR, SAVEPOINT, DECLARE CURSOR, SAVEPOINT, \
                 DECLARE CURSOR, within",
            ),
            ("ROLLBACK TO t; MOVE b", "ROLLBACK, MOVE 1, within"),
            ("MOVE c", "error 34000, failed"),
            // What is declared after one that is forgotten is of the one before.
            (
                "ROLLBACK TO t; DECLARE c CURSOR FOR SELECT 3 AS c; RELEASE t; \
                 SAVEPOINT u; ROLLBACK TO u; MOVE c",
                "ROLLBACK, DECLARE CURSOR, RELEASE, SAVEPOINT, ROLLBACK, MOVE 1, within",
            ),
            ("ROLLBACK TO s; MOVE a", "ROLLBACK, MOVE 1, within"),
            ("MOVE c", "error 34000, failed"),
            ("ROLLBACK TO s", "ROLLBACK, within"),
            ("MOVE b", "error 34000, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_client_asks_of_a_cursor_as_of_a_portal() {
    over(95, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        assert_eq!(client.sql("BEGIN").await, "BEGIN, within");
        // As psycopg does, whose cursor takes values and is described.
        let declare = "DECLARE c CURSOR FOR SELECT k, v FROM t WHERE k >= $1 ORDER BY k";
        let asks = Asks::default().run(declare, &[Some("1")]);
        assert_eq!(
            client.told(asks.describe("Pc").sync()).await,
            "parsed, bound, DECLARE CURSOR, gives [k:23 v:25], within"
        );
        let fetch = Asks::default().parse("next", "FETCH FORWARD 1 FROM c", &[]);
        assert_eq!(
            client.told(fetch.describe("Snext").sync()).await,
            "parsed, takes [], gives [k:23 v:25], within"
        );
        let next = || {
            let bound = Asks::default().bind(("", "next"), &[]);
            bound.describe("P").execute("", 0).sync()
        };
        assert_eq!(
            client.told(next()).await,
            "bound, gives [k:23 v:25], (1 one), FETCH 1, within"
        );
        // It goes on from there where it is run as a portal.
        assert_eq!(
            client.told(Asks::default().execute("c", 1).sync()).await,
            "(2 two), SELECT 1, within"
        );
        // A portal that ran does not run again.
        let begun = Asks::default().parse("", "SELECT k, v FROM t ORDER BY k", &[]);
        let begun = begun.bind(("p", ""), &[]).execute("p", 1).execute("p", 1);
        assert_eq!(
            client.told(begun.sync()).await,
            "parsed, bound, (1 one), more, (2 two), SELECT 1, within"
        );
        // Another of the name has other columns.
        let again = "CLOSE c; DECLARE c CURSOR FOR SELECT true AS b";
        assert_eq!(
            client.sql(again).await,
            "CLOSE CURSOR, DECLARE CURSOR, within"
        );
        assert_eq!(
            client.told(next()).await,
            "bound, gives [b:16], (t), FETCH 1, within"
        );
    });
}
