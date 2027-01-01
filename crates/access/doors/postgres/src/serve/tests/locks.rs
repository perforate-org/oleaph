//! Locks that connections take by `pg_advisory_lock` and its like.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use futures_util::future::join_all;
use oleaph_logs::{Entry as LogEntry, Limits, Logs, Owner, Place, Query};
use oleaph_query::Known;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_statements::Statements;
use openraft_rt_sim::SimRuntime;

use super::client::{Asks, Client, Server, over, over_known};
use super::{fill, follow};

/// A lock that is waited for is told as an empty text of the column `l`.
const TAKEN: &str = "gives [l:25], (), SELECT 1, idle";
const WITHIN: &str = "gives [l:25], (), SELECT 1, within";
const YES: &str = "gives [l:16], (t), SELECT 1, idle";
const NO: &str = "gives [l:16], (f), SELECT 1, idle";

//= docs/postgresql.md#locks
//# hold across all nodes
#[test]
fn a_lock_keeps_others_out_until_it_is_given_back() {
    over(30, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let taken = ("SELECT pg_advisory_lock(7) AS l", TAKEN);
        // It may take it again, and then gives it back as often.
        follow(&mut one, &[taken, taken]).await;
        let script = [
            ("SELECT pg_try_advisory_lock(7) AS l", NO),
            ("SELECT pg_try_advisory_lock_shared(7) AS l", NO),
            // These are no lock that anyone has.
            ("SELECT pg_try_advisory_lock(0, 7) AS l", YES),
            ("SELECT pg_try_advisory_lock(8) AS l", YES),
            ("SELECT pg_advisory_unlock(8) AS l", YES),
        ];
        follow(&mut other, &script).await;
        follow(&mut one, &[("SELECT pg_advisory_unlock(7) AS l", YES)]).await;
        let late = [("SELECT pg_try_advisory_lock(7) AS l", NO)];
        follow(&mut other, &late).await;

        other
            .send(Asks::default().query("SELECT pg_advisory_lock(7) AS l"))
            .await;
        follow(&mut one, &[("SELECT pg_advisory_unlock(7) AS l", YES)]).await;
        assert_eq!(other.until(b'Z').await, TAKEN);
        let none = [
            (
                "SELECT pg_advisory_unlock(7) AS l",
                "note 01000, gives [l:16], (f), SELECT 1, idle",
            ),
            (
                "SELECT pg_advisory_unlock(null::int) AS l",
                "gives [l:16], (-), SELECT 1, idle",
            ),
            (
                "SELECT pg_try_advisory_lock(null) AS l",
                "gives [l:16], (-), SELECT 1, idle",
            ),
        ];
        follow(&mut one, &none).await;
    });
}

#[test]
fn a_lock_may_be_shared() {
    over(31, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let shared = ("SELECT pg_try_advisory_lock_shared(1, 2) AS l", YES);
        follow(&mut one, &[shared]).await;
        follow(&mut other, &[shared]).await;
        let alone = "SELECT pg_try_advisory_lock(1, 2) AS l";
        let script = [
            (alone, NO),
            // It is held, but not so.
            (
                "SELECT pg_advisory_unlock(1, 2) AS l",
                "note 01000, gives [l:16], (f), SELECT 1, idle",
            ),
            ("SELECT pg_advisory_unlock_shared(1, 2) AS l", YES),
        ];
        follow(&mut one, &script).await;
        // Nobody else is in the way of its own.
        follow(&mut other, &[(alone, YES)]).await;
        follow(
            &mut one,
            &[("SELECT pg_try_advisory_lock_shared(1, 2) AS l", NO)],
        )
        .await;
    });
}

#[test]
fn a_lock_of_a_transaction_ends_with_it() {
    over(32, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let begun = "BEGIN; SELECT pg_advisory_xact_lock(3) AS l";
        let told = "BEGIN, gives [l:25], (), SELECT 1, within";
        let seen = "SELECT pg_try_advisory_xact_lock(3) AS l";
        for (end, ended) in [("COMMIT", "COMMIT, idle"), ("ROLLBACK", "ROLLBACK, idle")] {
            follow(&mut one, &[(begun, told)]).await;
            follow(&mut other, &[(seen, NO)]).await;
            let kept = "note 01000, gives [l:16], (f), SELECT 1, within";
            let script = [("SELECT pg_advisory_unlock(3) AS l", kept), (end, ended)];
            follow(&mut one, &script).await;
            // By itself, a statement is a transaction.
            follow(&mut other, &[(seen, YES)]).await;
        }
        // One that the connection took too stays with it.
        let script = [
            ("SELECT pg_advisory_lock(3) AS l", TAKEN),
            (begun, told),
            ("SELECT 1 / 0", "error 22012, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut one, &script).await;
        follow(&mut other, &[(seen, NO)]).await;
    });
}

#[test]
fn a_transaction_does_not_go_by_a_lock_that_was_given_back() {
    over(39, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        fill(&mut one).await;
        let lock = "SELECT pg_try_advisory_lock(9) AS l";
        let within = "gives [l:16], (t), SELECT 1, within";
        for unlock in [
            ("SELECT pg_advisory_unlock(9) AS l", within),
            ("SELECT pg_advisory_unlock_all() AS l", WITHIN),
        ] {
            let script = [
                (lock, YES),
                ("BEGIN", "BEGIN, within"),
                ("UPDATE t SET v = 'x' WHERE k = 1", "UPDATE 1, within"),
                unlock,
            ];
            follow(&mut one, &script).await;
            let taken = [(lock, YES), ("SELECT pg_advisory_unlock(9) AS l", YES)];
            follow(&mut other, &taken).await;
            follow(&mut one, &[("COMMIT", "COMMIT, idle")]).await;
        }
    });
}

//= docs/postgresql.md#settings
//# `statement_timeout` stops a statement that runs longer with `57014`
#[test]
fn a_statement_runs_no_longer_than_is_set() {
    over(185, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        follow(&mut one, &[("SELECT pg_advisory_lock(4) AS l", TAKEN)]).await;
        let waits = "SELECT pg_advisory_lock(4) AS l";
        let both = format!("SELECT 1; {waits}");
        let told = other.sql("SET statement_timeout = '300ms'").await;
        assert_eq!(told, "SET, idle");
        assert_eq!(other.sql(waits).await, "error 57014, idle");
        let said = other.fields(waits).await;
        let late = "M canceling statement due to statement timeout";
        assert!(said.iter().any(|field| field == late), "{said:?}");
        // Each of them has as long, and those that are faster run.
        assert!(
            other
                .sql(&both)
                .await
                .ends_with("SELECT 1, error 57014, idle")
        );
        assert!(other.sql("SELECT 1").await.ends_with("SELECT 1, idle"));
        let script = [
            (
                "BEGIN; SET LOCAL statement_timeout = 0",
                "BEGIN, SET, within",
            ),
            ("COMMIT", "COMMIT, idle"),
            (
                "SHOW statement_timeout",
                "gives [statement_timeout:25], (300ms), SHOW, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            (waits, "error 57014, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut other, &script).await;
        // What changes something by itself is made whole, or stopped and not at all.
        let made = other
            .sql("CREATE TABLE kept (id INT PRIMARY KEY, n INT)")
            .await;
        assert_eq!(made, "CREATE TABLE, idle");
        let filled = other.sql("INSERT INTO kept VALUES (1, 0)").await;
        assert_eq!(filled, "INSERT 0 1, idle");
        let changes = "SET statement_timeout = 1; UPDATE kept SET n = n + 1";
        assert_eq!(other.sql(changes).await, "SET, error 57014, idle");
        let rest = "SET statement_timeout = 0; SELECT n FROM kept";
        let there = "SET, gives [n:23], (0), SELECT 1, idle";
        follow(&mut other, &[(rest, there)]).await;
        // The shorter of the two has it stop.
        follow(&mut other, &[("SET lock_timeout = '100ms'", "SET, idle")]).await;
        assert_eq!(other.sql(waits).await, "error 55P03, idle");
    });
}

/// A connection is told `why` once nobody goes on with what was `asked` there.
async fn tires(server: &'static Server, asked: &[(&str, &str)], why: &str) {
    let mut one = Client::of(server).await;
    follow(&mut one, asked).await;
    assert_eq!(one.until(b'Z').await, why, "{asked:?}");
}

/// A connection goes on with what was `asked` there, however long that is after, and is
/// told `then`.
async fn stays(server: &'static Server, asked: &[(&str, &str)], then: &str) {
    let mut one = Client::of(server).await;
    follow(&mut one, asked).await;
    SimRuntime::sleep(Duration::from_millis(600)).await;
    assert_eq!(one.sql("SELECT 1").await, then, "{asked:?}");
}

const BEGUN: (&str, &str) = ("BEGIN", "BEGIN, within");

//= docs/postgresql.md#settings
//# `idle_session_timeout` ends a connection whose client asks for nothing
//= docs/postgresql.md#settings
//# `idle_in_transaction_session_timeout` one that leaves a transaction open
//= docs/postgresql.md#settings
//# `transaction_timeout` one whose transaction takes longer
//= docs/postgresql.md#settings
//# What the transaction did is undone, and the locks of the connection are free.
#[test]
fn a_client_that_is_silent_for_too_long_is_told_to_leave() {
    over(186, async |server| {
        let idle = ("SET idle_session_timeout = '300ms'", "SET, idle");
        let within = (
            "SET idle_in_transaction_session_timeout = '300ms'",
            "SET, idle",
        );
        let whole = ("SET transaction_timeout = '300ms'", "SET, idle");
        let failed = ("SELECT 1/0", "error 22012, failed");
        let runs = "gives [?column?:23], (1), SELECT 1, idle";
        tires(server, &[idle], "error 57P05, left").await;
        tires(server, &[within, BEGUN], "error 25P03, left").await;
        tires(server, &[within, BEGUN, failed], "error 25P03, left").await;
        tires(server, &[whole, BEGUN], "error 25P04, left").await;
        // The one that is over first says why, and the whole of it where both are.
        tires(server, &[whole, within, BEGUN], "error 25P04, left").await;
        // Each is of its own time only.
        stays(server, &[within, whole], runs).await;
        let aborted = "error 25P02, failed";
        stays(server, &[whole, BEGUN, failed], aborted).await;
        let inside = "gives [?column?:23], (1), SELECT 1, within";
        stays(server, &[idle, BEGUN], inside).await;
        // What was changed is gone, and so are the locks.
        let mut one = Client::of(server).await;
        fill(&mut one).await;
        let add = (
            "INSERT INTO t (k, v) VALUES (3, 'three')",
            "INSERT 0 1, within",
        );
        let lock = ("SELECT pg_advisory_lock(4) AS l", WITHIN);
        tires(server, &[within, BEGUN, add, lock], "error 25P03, left").await;
        follow(&mut one, &[("SELECT pg_try_advisory_lock(4) AS l", YES)]).await;
        let left = (
            "SELECT k FROM t WHERE k = 3",
            "gives [k:23], SELECT 0, idle",
        );
        follow(&mut one, &[left]).await;
    });
}

#[test]
fn a_transaction_that_takes_too_long_ends_with_its_connection() {
    over(187, async |server| {
        let mut one = Client::of(server).await;
        follow(&mut one, &[("SELECT pg_advisory_lock(4) AS l", TAKEN)]).await;
        let waits = "SELECT pg_advisory_lock(4) AS l";
        let whole = ("SET transaction_timeout = '300ms'", "SET, idle");
        let same = ("SET statement_timeout = '300ms'", "SET, idle");
        // A statement by itself is one, and that is said where both are over.
        for set in [vec![whole], vec![same, whole]] {
            let mut other = Client::of(server).await;
            follow(&mut other, &set).await;
            assert_eq!(other.sql(waits).await, "error 25P04, left");
        }
        let mut apart = Client::of(server).await;
        let asks = Asks::default().run("SET transaction_timeout = '300ms'", &[]);
        assert_eq!(apart.told(asks.sync()).await, "parsed, bound, SET, idle");
        let next = Asks::default().run(waits, &[]);
        assert_eq!(
            apart.told(next.sync()).await,
            "parsed, bound, error 25P04, left"
        );
        // What is set while it goes on counts from there.
        let mut third = Client::of(server).await;
        follow(&mut third, &[BEGUN]).await;
        SimRuntime::sleep(Duration::from_millis(600)).await;
        let set = ("SET LOCAL transaction_timeout = '400ms'", "SET, within");
        let runs = "gives [?column?:23], (1), SELECT 1, within";
        follow(&mut third, &[set]).await;
        SimRuntime::sleep(Duration::from_millis(200)).await;
        follow(&mut third, &[("SELECT 1", runs)]).await;
        assert_eq!(third.until(b'Z').await, "error 25P04, left");
    });
}

//= docs/postgresql.md#settings
//# The time of a `COPY` includes that in which the client sends its rows.
#[test]
fn a_copy_runs_no_longer_than_is_set() {
    over(188, async |server| {
        let mut one = Client::of(server).await;
        fill(&mut one).await;
        follow(
            &mut one,
            &[("SET statement_timeout = '300ms'", "SET, idle")],
        )
        .await;
        // The time that the client takes to send them counts.
        let copy = "COPY t (k, v) FROM STDIN";
        one.send(Asks::default().query(copy)).await;
        SimRuntime::sleep(Duration::from_millis(600)).await;
        let rest = Asks::default().copied("7\tx\n").copied_all();
        let told = one.told(rest.query("SELECT k FROM t WHERE k = 7")).await;
        assert_eq!(told, "in 0 [0, 0], error 57014, idle");
        assert_eq!(one.until(b'Z').await, "gives [k:23], SELECT 0, idle");
    });
}

#[test]
fn a_connection_that_leaves_has_no_locks() {
    over(33, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        follow(&mut one, &[("SELECT pg_advisory_lock(4) AS l", TAKEN)]).await;
        // Less than the locks of one that is silent last.
        follow(&mut other, &[("SET lock_timeout = '9s'", "SET, idle")]).await;
        other
            .send(Asks::default().query("SELECT pg_advisory_lock(4) AS l"))
            .await;
        drop(one);
        assert_eq!(other.until(b'Z').await, TAKEN);

        // What a pool sends as it takes a connection back.
        let reset = "SELECT pg_advisory_unlock_all() AS l; CLOSE ALL; UNLISTEN *; RESET ALL";
        let told = other.sql(reset).await;
        let all = "gives [l:25], (), SELECT 1, CLOSE CURSOR ALL, UNLISTEN, RESET, idle";
        assert_eq!(told, all);
        // There are no cursors.
        follow(&mut other, &[("CLOSE c", "error 34000, idle")]).await;
        let mut third = Client::of(server).await;
        follow(&mut third, &[("SELECT pg_try_advisory_lock(4) AS l", YES)]).await;
        follow(&mut third, &[("DISCARD ALL", "DISCARD ALL, idle")]).await;
        follow(&mut other, &[("SELECT pg_try_advisory_lock(4) AS l", YES)]).await;
    });
}

//= docs/postgresql.md#locks
//# `lock_timeout` bounds the wait.
#[test]
fn who_waits_too_long_is_told_so() {
    let dir = tempfile::tempdir().unwrap();
    let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
    let statements = Arc::new(Statements::open(dir.path(), &logs).unwrap());
    let known = Known::counting(Arc::clone(&statements));
    over_known(34, known, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        follow(&mut one, &[("SELECT pg_advisory_lock(5) AS l", TAKEN)]).await;
        let wait = "SELECT pg_advisory_lock(5) AS l";
        let script = [
            (
                "SHOW lock_timeout",
                "gives [lock_timeout:25], (0), SHOW, idle",
            ),
            ("SET lock_timeout = '2 parsecs'", "error 22023, idle"),
            ("SET lock_timeout = '2s'", "SET, idle"),
            (
                "SHOW lock_timeout",
                "gives [lock_timeout:25], (2s), SHOW, idle",
            ),
            (wait, "error 55P03, idle"),
            ("SET lock_timeout = 300", "SET, idle"),
            ("BEGIN", "BEGIN, within"),
            (wait, "error 55P03, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
            ("RESET lock_timeout", "RESET, idle"),
        ];
        follow(&mut other, &script).await;

        other.send(Asks::default().query(wait)).await;
        // Only what runs already can be stopped.
        SimRuntime::sleep(Duration::from_secs(3)).await;
        let mut third = Client::dialed(server);
        third.cancel(other.key()).await;
        assert_eq!(other.until(b'Z').await, "error 57014, idle");
        // It is not held by one who gave up.
        follow(&mut one, &[("SELECT pg_advisory_unlock(5) AS l", YES)]).await;
        follow(&mut one, &[("SELECT pg_try_advisory_lock(5) AS l", YES)]).await;
    });
    let here = SpaceId::DEFAULT.get().into();
    let found = logs
        .find(&Owner::database(Place::Space(here)), &Query::last(99))
        .unwrap();
    let failed = |entry: &LogEntry| {
        let why = entry.outcome().reason()?.to_owned();
        Some((entry.work().asked().to_owned(), why))
    };
    let failed: BTreeSet<_> = found.entries().iter().filter_map(failed).collect();
    let why = ["55P03 lock_not_available", "57014 query_canceled"];
    let waited = "SELECT pg_advisory_lock(?) AS l";
    assert_eq!(failed, why.map(|why| (waited.into(), why.into())).into());
    let ever = UNIX_EPOCH..=UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX));
    let asked = statements.asked(here, ever).unwrap();
    let (_, summary) = asked
        .into_iter()
        .find(|(statement, _)| statement.text() == waited)
        .unwrap();
    assert_eq!((summary.count(), summary.failed()), (4, 3), "one took it");
}

//= docs/postgresql.md#locks
//# one of them is told `40P01`
#[test]
fn of_those_who_wait_for_each_other_one_gives_up() {
    over(35, async |server| {
        let mut clients = Vec::new();
        for place in 0..3 {
            let mut client = Client::of(server).await;
            let first = format!("BEGIN; SELECT pg_advisory_xact_lock({place}) AS l");
            let begun = "BEGIN, gives [l:25], (), SELECT 1, within";
            assert_eq!(client.sql(&first).await, begun);
            clients.push(client);
        }
        for (place, client) in clients.iter_mut().enumerate() {
            let next = (place + 1) % 3;
            let sql = format!("SELECT pg_advisory_xact_lock({next}) AS l");
            client.send(Asks::default().query(&sql)).await;
        }
        // Whoever has what it waited for ends, and so the next has it too.
        let ends = clients.into_iter().map(async |mut client| {
            let told = client.until(b'Z').await;
            let _ended = client.sql("COMMIT").await;
            told
        });
        let mut told = join_all(ends).await;
        told.sort_unstable();
        assert_eq!(told, ["error 40P01, failed", WITHIN, WITHIN]);
    });
}

#[test]
fn a_lock_is_named_by_what_a_statement_is_given() {
    over(36, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let sql = "SELECT pg_try_advisory_lock(hashtext($1)) AS l";
        let named = |name| Asks::default().run(sql, &[Some(name)]).sync();
        let (yes, no) = ["t", "f"]
            .map(|told| format!("parsed, bound, ({told}), SELECT 1, idle"))
            .into();
        assert_eq!(one.told(named("jobs")).await, yes);
        assert_eq!(other.told(named("jobs")).await, no);
        assert_eq!(other.told(named("mail")).await, yes);
    });
}

#[test]
fn what_is_begun_goes_by_the_locks_that_are_not_given_back() {
    over(41, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        fill(&mut one).await;
        let begun = [
            ("SELECT pg_advisory_lock(8) AS l", TAKEN),
            ("SELECT pg_advisory_lock(9) AS l", TAKEN),
            ("BEGIN", "BEGIN, within"),
            ("DELETE FROM t WHERE k = 1", "DELETE 1, within"),
            (
                "SELECT pg_advisory_unlock(8) AS l",
                "gives [l:16], (t), SELECT 1, within",
            ),
        ];
        follow(&mut one, &begun).await;
        server.forget("holder").await;
        let next = [("SELECT pg_try_advisory_lock(9) AS l", YES)];
        follow(&mut other, &next).await;
        assert_eq!(one.sql("COMMIT").await, "error 40001, idle");
    });
}

#[test]
fn who_waits_for_less_than_a_second_is_in_no_circle() {
    over(42, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        let clients = [(&mut one, 1), (&mut other, 2)];
        let mut waiting = Vec::new();
        for (client, first) in clients {
            let held = format!("SELECT pg_advisory_lock({first}) AS l");
            let patience = "SET lock_timeout = '600ms'";
            follow(client, &[(&held, TAKEN), (patience, "SET, idle")]).await;
            waiting.push((client, first));
        }
        for (client, first) in &mut waiting {
            let wished = format!("SELECT pg_advisory_lock({}) AS l", 3 - *first);
            client.send(Asks::default().query(&wished)).await;
        }
        for (client, _) in waiting {
            assert_eq!(client.until(b'Z').await, "error 55P03, idle");
        }
    });
}

//= docs/postgresql.md#locks
//# a transaction that it began while it held a lock is not committed
#[test]
fn what_began_with_a_lock_that_is_gone_is_not_done() {
    over(37, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        fill(&mut one).await;
        let add = "INSERT INTO t (k, v) VALUES (3, 'three')";
        let begun = [
            ("SELECT pg_advisory_lock(9) AS l", TAKEN),
            ("BEGIN", "BEGIN, within"),
            (add, "INSERT 0 1, within"),
        ];
        follow(&mut one, &begun).await;
        // As if it could not say that it is there.
        server.forget("holder").await;
        let next = [("SELECT pg_try_advisory_lock(9) AS l", YES)];
        follow(&mut other, &next).await;
        assert_eq!(one.sql("COMMIT").await, "error 40001, idle");
        // It is told as soon as it learns of it, and leaves.
        SimRuntime::sleep(Duration::from_secs(10)).await;
        assert_eq!(one.sql("SELECT 1 AS a").await, "error 57P01, left");

        // One that gave it back before did not count on it.
        let done = [
            ("BEGIN", "BEGIN, within"),
            (add, "INSERT 0 1, within"),
            (
                "SELECT pg_advisory_unlock(9) AS l",
                "gives [l:16], (t), SELECT 1, within",
            ),
            ("COMMIT", "COMMIT, idle"),
        ];
        follow(&mut other, &done).await;
    });
}

#[test]
fn who_waited_once_is_in_no_circle() {
    over(38, async |server| {
        let (mut one, mut other) = (Client::of(server).await, Client::of(server).await);
        // Which of the two is to give up in a circle is not known.
        for round in 0..2 {
            let held = format!("SELECT pg_advisory_lock({round}, 1) AS l");
            let wished = format!("SELECT pg_advisory_lock({round}, 2) AS l");
            follow(&mut one, &[(&held, TAKEN)]).await;
            follow(&mut other, &[(&wished, TAKEN)]).await;
            follow(&mut one, &[("SET lock_timeout = '3s'", "SET, idle")]).await;
            follow(&mut one, &[(&wished, "error 55P03, idle")]).await;
            follow(&mut one, &[("SET lock_timeout = 0", "SET, idle")]).await;
            other.send(Asks::default().query(&held)).await;
            SimRuntime::sleep(Duration::from_secs(3)).await;
            let free = format!("SELECT pg_advisory_unlock({round}, 1) AS l");
            follow(&mut one, &[(&free, YES)]).await;
            assert_eq!(other.until(b'Z').await, TAKEN);
            std::mem::swap(&mut one, &mut other);
        }
    });
}
