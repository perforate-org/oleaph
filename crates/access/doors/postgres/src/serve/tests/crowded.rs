//! What clients get of a server that has little room left.

use std::fmt::Write as _;
use std::time::Duration;

use futures_util::future::join;
use oleaph_doors::{Load, Store};
use oleaph_raft::rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use super::client::{Asks, Client, over};

/// Room for a megabyte, of which one client may take half.
fn megabyte() -> (Store, Load) {
    let store = Store::of(1 << 20);
    let load = Load::within(&store, None);
    (store, load)
}

/// What `store` has room for beside what its client takes.
fn left(store: &Store) -> usize {
    let mut load = Load::within(store, None);
    let mut steps = (0..=1_usize << 9).rev().map(|step| step << 10);
    steps.find(|most| load.hold(*most).is_ok()).unwrap()
}

/// Takes all of `store` that others may, a little at a time, once a query holds
/// much of it.
async fn crowd(store: &Store) -> Vec<Load> {
    for _ in 0..100_000 {
        if left(store) < (1 << 19) - 100_000 {
            break;
        }
        SimRuntime::sleep(Duration::from_micros(20)).await;
    }
    let mut others = Vec::new();
    for _ in 0..64 {
        let mut load = Load::within(store, None);
        if load.hold(1 << 13).is_err() {
            break;
        }
        others.push(load);
    }
    others
}

/// `count` letters.
fn letters(count: usize) -> String {
    "x".repeat(count)
}

/// `told`, where a value of many letters says how many.
fn short(told: &str) -> String {
    let mut short = String::new();
    let mut rest = told;
    while let Some(start) = rest.find("xxxx") {
        let (before, value) = rest.split_at(start);
        let after = value.trim_start_matches('x');
        let length = value.len().saturating_sub(after.len());
        write!(short, "{before}<{length}>").unwrap();
        rest = after;
    }
    short + rest
}

//= docs/protection.md#memory-for-requests
//# What clients send is in memory until it is answered.
//= docs/protection.md#memory-for-requests
//# A PostgreSQL client whose message finds none is told `53200` and loses
//# its connection.
#[test]
fn a_client_that_sends_more_than_there_is_room_for_is_told_and_left() {
    over(1, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let sql = |length| format!("SELECT length('{}')", letters(length));
        let long = client.sql(&sql(100_000)).await;
        assert_eq!(long, "gives [length:23], (100000), SELECT 1, idle");
        let next = client.sql("SELECT 1 AS a").await;
        assert_eq!(next, "gives [a:23], (1), SELECT 1, idle");
        assert!(left(&store) > 500_000, "what was answered is let go");

        // All of it goes out before the server may leave.
        let longer = client.told_amid(Asks::default().query(&sql(600_000)));
        let longer = longer.await;
        assert_eq!(longer, "error 53200, left");
        assert_eq!(left(&store), 1 << 19, "nothing of it is kept");
    });
}

//= docs/protection.md#memory-for-requests
//# **So does what a connection keeps between its requests**
#[test]
fn a_client_keeps_as_many_statements_as_there_is_room_for() {
    over(2, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let sql = format!("SELECT '{}' AS a", letters(50_000));
        let mut told = Vec::new();
        for next in 0..6 {
            let asks = Asks::default().parse(&format!("s{next}"), &sql, &[]);
            told.push(client.told(asks.sync()).await);
        }
        let kept = told
            .iter()
            .take_while(|answer| *answer == "parsed, idle")
            .count();
        assert!((3..=5).contains(&kept), "{kept} of a hundred thousand each");
        assert_eq!(told[kept], "error 53200, idle");
        let full = left(&store);
        let closed = client.told(Asks::default().close("Ss0").sync()).await;
        assert_eq!(closed, "closed, idle");
        assert!(left(&store) > full + 40_000, "one is let go");
        let more = client.told(Asks::default().parse("t", &sql, &[]).sync());
        assert_eq!(more.await, "parsed, idle", "which leaves room for one");
        assert_eq!(client.sql("DISCARD ALL").await, "DISCARD ALL, idle");
        assert!(left(&store) > 500_000);
    });
}

//= docs/protection.md#memory-for-requests
//# A statement of PostgreSQL that finds more rows than there is room for
//# fails with `53200`, unless it has changed something for good.
#[test]
fn a_client_has_as_many_rows_waiting_as_there_is_room_for() {
    over(3, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let rows = |count| format!("SELECT repeat('x', {count}) AS a");
        let sent = |count| format!("gives [a:25], (<{count}>), SELECT 1, idle");
        assert_eq!(short(&client.sql(&rows(100_000)).await), sent(100_000));
        assert_eq!(client.sql(&rows(600_000)).await, "error 53200, idle");

        // Those of a portal count until they are sent, or it is forgotten.
        let bound = |name: &str| {
            let asks = Asks::default().parse("", &rows(100_000), &[]);
            asks.bind((name, ""), &[])
        };
        assert_eq!(client.sql("BEGIN").await, "BEGIN, within");
        let asks = bound("a").execute("a", 0).sync();
        let told = "parsed, bound, (<100000>), SELECT 1, within";
        assert_eq!(short(&client.told(asks).await), told);
        assert!(left(&store) > 500_000, "it was sent");
        let mut answers = Vec::new();
        for name in "bcdefghi".chars() {
            let cursor = format!("DECLARE {name} CURSOR FOR {}", rows(100_000));
            answers.push(client.sql(&cursor).await);
        }
        let declared = answers
            .iter()
            .take_while(|answer| *answer == "DECLARE CURSOR, within");
        let declared = declared.count();
        assert!((2..7).contains(&declared), "{answers:?}");
        assert_eq!(answers[declared], "error 53200, failed");
        assert_eq!(client.sql("ROLLBACK").await, "ROLLBACK, idle");
        assert!(left(&store) > 500_000);
        assert_eq!(short(&client.sql(&rows(100_000)).await), sent(100_000));
    });
}

//= docs/protection.md#memory-for-requests
//# A statement of PostgreSQL that finds more rows than there is room for
//# fails with `53200`, unless it has changed something for good.
#[test]
fn a_change_that_is_made_is_told_of_however_little_room_there_is() {
    over(4, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let made = client.sql("CREATE TABLE t (k INT PRIMARY KEY, v TEXT)");
        assert_eq!(made.await, "CREATE TABLE, idle");
        let add =
            |key| format!("INSERT INTO t VALUES ({key}, repeat('x', 150000)) RETURNING v AS a");
        let told = "gives [a:25], (<150000>), INSERT 0 1, idle";
        let (first, others) = join(client.sql(&add(1)), crowd(&store)).await;
        assert_eq!(short(&first), told);
        drop(others);
        let copy = format!("COPY ({}) TO STDOUT", add(3));
        let (copied, crowding) = join(client.sql(&copy), crowd(&store)).await;
        assert!(copied.ends_with("all, COPY 1, idle"), "{}", short(&copied));
        // One that finds no room before that is not made.
        assert_eq!(client.sql(&add(2)).await, "error 53200, idle");
        drop(crowding);
        let count = client.sql("SELECT count(*) AS a FROM t").await;
        assert_eq!(count, "gives [a:20], (2), SELECT 1, idle");
    });
}

//= docs/protection.md#memory-for-requests
//# **To read a query takes memory as well**: 512 bytes for each word and
//# sign, and 12 KiB more for each query within it.
//= docs/protection.md#memory-for-requests
//# One that finds no room for that is refused in the same way, before
//# it is read.
#[test]
fn a_statement_that_there_is_no_room_to_read_is_refused() {
    over(9, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let list = |count| {
            format!(
                "SELECT count(*) AS a FROM (VALUES (0{})) t",
                ", 1".repeat(count)
            )
        };
        let counted = "gives [a:20], (1), SELECT 1, idle";
        assert_eq!(client.sql(&list(100)).await, counted);
        assert_eq!(client.sql(&list(600)).await, "error 53200, idle");
        let asks = Asks::default().parse("", &list(601), &[]).sync();
        assert_eq!(client.told(asks).await, "error 53200, idle");
        // Neither is it read to tell which tables it is about.
        let made = client.sql("CREATE TEMP TABLE own (k INT)").await;
        assert_eq!(made, "CREATE TABLE, idle");
        assert_eq!(client.sql(&list(602)).await, "error 53200, idle");
        // So many that say nothing are too many as well.
        assert_eq!(client.sql(&"; ".repeat(5_000)).await, "error 53200, idle");
        assert!(left(&store) > 450_000, "nothing of them is kept");
        assert_eq!(client.sql(&list(101)).await, counted);
    });
}

#[test]
fn rows_of_a_copy_that_find_no_room_are_not_added() {
    over(5, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let made = client.sql("CREATE TABLE t (v TEXT)").await;
        assert_eq!(made, "CREATE TABLE, idle");
        // Pieces of a line, of which `count` come.
        let rows = |count| {
            let asks = Asks::default().query("COPY t FROM STDIN");
            let pieces = std::iter::repeat_n(letters(30_000), count);
            pieces.fold(asks, Asks::copied).copied_all()
        };
        let fit = client.told(rows(2)).await;
        assert!(fit.ends_with("COPY 1, idle"), "{fit}");
        let unfit = client.told(rows(8)).await;
        assert!(unfit.ends_with("error 53200, idle"), "{unfit}");
        let crowded = client.told_amid(rows(18)).await;
        assert!(crowded.ends_with("error 53200, idle"), "{crowded}");
        // The next pieces find no room either, before they are looked at.
        assert_eq!(client.until(b'Z').await, "error 53200, left");
        assert_eq!(left(&store), 1 << 19);
    });
}

//= docs/protection.md#memory-for-requests
//# **What a query holds while it runs counts too**: its rows, what it
//# read, and what its transaction changed so far.
//= docs/protection.md#memory-for-requests
//# One that finds no room fails with `53200` over PostgreSQL and `503`
//# over HTTP, and the others go on.
#[test]
fn what_a_query_holds_while_it_runs_finds_room_or_it_fails() {
    over(6, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        // What is drawn is drawn here, and by no shard for it.
        let drawn = "SELECT random() AS r FROM generate_series(1";
        let counted = |rows| format!("SELECT count(r) AS a FROM ({drawn}, {rows})) AS q");
        let told = "gives [a:20], (1000), SELECT 1, idle";
        assert_eq!(client.sql(&counted(1000)).await, told);
        assert_eq!(client.sql(&counted(100_000)).await, "error 53200, idle");
        assert_eq!(left(&store), 1 << 19, "it left all");
        assert_eq!(client.sql(&counted(1000)).await, told);

        // What a transaction changed counts until that is over.
        let made = client.sql("CREATE TABLE t (k INT PRIMARY KEY, v TEXT)");
        assert_eq!(made.await, "CREATE TABLE, idle");
        assert_eq!(client.sql("BEGIN").await, "BEGIN, within");
        let mut answers = Vec::new();
        for key in 0..32 {
            let add = format!("INSERT INTO t VALUES ({key}, '{}')", letters(30_000));
            answers.push(client.sql(&add).await);
        }
        let added = answers
            .iter()
            .take_while(|answer| *answer == "INSERT 0 1, within");
        let added = added.count();
        assert!((3..32).contains(&added), "{answers:?}");
        assert_eq!(answers[added], "error 53200, failed");
        assert_eq!(client.sql("ROLLBACK").await, "ROLLBACK, idle");
        assert!(left(&store) > 500_000, "it left all");
    });
}

//= docs/protection.md#memory-for-requests
//# **So does what a connection keeps between its requests**
#[test]
fn what_temporary_tables_hold_finds_room_or_is_not_added() {
    over(7, async |server| {
        let (store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let made = client.sql("CREATE TEMP TABLE t (v TEXT)").await;
        assert_eq!(made, "CREATE TABLE, idle");
        let add = |many| format!("INSERT INTO t VALUES ('{}')", letters(many));
        assert_eq!(client.sql(&add(20_000)).await, "INSERT 0 1, idle");
        assert_eq!(client.sql(&add(150_000)).await, "error 53200, idle");
        let count = client.sql("SELECT count(*) AS a FROM t").await;
        assert_eq!(count, "gives [a:20], (1), SELECT 1, idle");
        let mut answers = Vec::new();
        for _ in 0..32 {
            answers.push(client.sql(&add(20_000)).await);
        }
        let added = answers
            .iter()
            .take_while(|answer| *answer == "INSERT 0 1, idle");
        let added = added.count();
        assert!((3..32).contains(&added), "{answers:?}");
        assert_eq!(answers[added], "error 53200, idle");
        assert!(left(&store) < (1 << 19) - 50_000, "they are kept");
        assert_eq!(client.sql("DROP TABLE t").await, "DROP TABLE, idle");
        assert_eq!(client.sql("CREATE TEMP TABLE t (v TEXT)").await, made);
        assert_eq!(client.sql(&add(20_000)).await, "INSERT 0 1, idle");
    });
}
