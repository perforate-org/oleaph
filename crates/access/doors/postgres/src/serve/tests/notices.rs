//! What clients tell each other by `NOTIFY`.

use super::client::{Asks, Client, over};
use super::{fill, follow};

#[test]
fn whoever_listens_hears_what_another_says() {
    over(120, async |server| {
        let mut hears = Client::of(server).await;
        let mut says = Client::of(server).await;
        fill(&mut says).await;
        assert_eq!(hears.sql("LISTEN jobs").await, "LISTEN, idle");
        follow(&mut says, &[("NOTIFY jobs, 'first'", "NOTIFY, idle")]).await;
        // It is told though it asks nothing.
        assert_eq!(hears.until(b'A').await, "hears jobs \"first\"");
        let told = says.sql("SELECT pg_notify('jobs', v) FROM t").await;
        assert_eq!(told, "gives [pg_notify:25], (), (), SELECT 2, idle");
        assert_eq!(hears.until(b'A').await, "hears jobs \"one\"");
        assert_eq!(hears.until(b'A').await, "hears jobs \"two\"");
        let left = hears.sql("NOTIFY jobs; UNLISTEN jobs").await;
        assert_eq!(left, "NOTIFY, UNLISTEN, idle");
        follow(&mut says, &[("NOTIFY jobs, 'late'", "NOTIFY, idle")]).await;
        assert_eq!(
            hears.sql("SELECT 1 AS a").await,
            "gives [a:23], (1), SELECT 1, idle"
        );
    });
}

#[test]
fn nobody_hears_of_a_transaction_before_it_is_done() {
    over(121, async |server| {
        let mut hears = Client::of(server).await;
        let mut says = Client::of(server).await;
        fill(&mut says).await;
        assert_eq!(hears.sql("LISTEN a").await, "LISTEN, idle");
        follow(
            &mut says,
            &[
                ("BEGIN", "BEGIN, within"),
                ("LISTEN a", "LISTEN, within"),
                ("NOTIFY a, '1'", "NOTIFY, within"),
                ("SAVEPOINT s", "SAVEPOINT, within"),
                ("NOTIFY a, 'undone'", "NOTIFY, within"),
                (
                    "INSERT INTO t (k, v) VALUES (3, 'x') RETURNING pg_notify('a', 'undone') AS n",
                    "gives [n:25], (), INSERT 0 1, within",
                ),
                ("ROLLBACK TO s", "ROLLBACK, within"),
                (
                    "SELECT pg_notify('a', '2') AS n",
                    "gives [n:25], (), SELECT 1, within",
                ),
                ("NOTIFY a, '1'", "NOTIFY, within"),
            ],
        )
        .await;
        let nothing = "gives [a:23], (1), SELECT 1, idle";
        assert_eq!(hears.sql("SELECT 1 AS a").await, nothing);
        // Whoever says it hears it too, once.
        let told = says.sql("COMMIT").await;
        assert_eq!(told, "COMMIT, hears a \"1\", hears a \"2\", idle");
        assert_eq!(hears.until(b'A').await, "hears a \"1\"");
        assert_eq!(hears.until(b'A').await, "hears a \"2\"");
        follow(
            &mut says,
            &[
                ("BEGIN", "BEGIN, within"),
                ("NOTIFY a, 'never'", "NOTIFY, within"),
                ("UNLISTEN *", "UNLISTEN, within"),
                ("ROLLBACK", "ROLLBACK, idle"),
                // Several that come together are done together, or not.
                (
                    "NOTIFY a, 'never'; SELECT 1 / 0",
                    "NOTIFY, error 22012, idle",
                ),
                ("NOTIFY a, '3'", "NOTIFY, hears a \"3\", idle"),
                ("DISCARD ALL", "DISCARD ALL, idle"),
                ("NOTIFY a, '4'", "NOTIFY, idle"),
            ],
        )
        .await;
        assert_eq!(hears.until(b'A').await, "hears a \"3\"");
        assert_eq!(hears.until(b'A').await, "hears a \"4\"");
    });
}

#[test]
fn whoever_is_in_a_transaction_hears_once_it_is_over() {
    over(122, async |server| {
        let mut hears = Client::of(server).await;
        let mut says = Client::of(server).await;
        let begun = hears.sql("LISTEN a; BEGIN").await;
        assert_eq!(begun, "LISTEN, BEGIN, within");
        assert_eq!(hears.sql("COMMIT").await, "COMMIT, idle");
        assert_eq!(hears.sql("BEGIN").await, "BEGIN, within");
        assert_eq!(says.sql("NOTIFY a, 'x'").await, "NOTIFY, idle");
        let read = hears.sql("SELECT 1 AS a").await;
        assert_eq!(read, "gives [a:23], (1), SELECT 1, within");
        assert_eq!(hears.sql("COMMIT").await, "COMMIT, hears a \"x\", idle");
    });
}

#[test]
fn a_notice_is_to_be_sound() {
    over(123, async |server| {
        let mut client = Client::of(server).await;
        follow(
            &mut client,
            &[
                ("SELECT pg_notify('', 'x') AS n", "error 22023, idle"),
                ("SELECT pg_notify(NULL, 'x') AS n", "error 22023, idle"),
                (
                    "SELECT pg_notify('a', repeat('x', 8000)) AS n",
                    "error 22023, idle",
                ),
                (
                    "SELECT pg_notify('a', NULL) AS n",
                    "gives [n:25], (), SELECT 1, idle",
                ),
                ("LISTEN a", "LISTEN, idle"),
            ],
        )
        .await;
        let sent = Asks::default().run("SELECT pg_notify($1, $2) AS n", &[Some("a"), Some("x")]);
        client.send(sent.sync()).await;
        let told = client.until(b'Z').await;
        assert_eq!(told, "parsed, bound, (), SELECT 1, hears a \"x\", idle");
    });
}
