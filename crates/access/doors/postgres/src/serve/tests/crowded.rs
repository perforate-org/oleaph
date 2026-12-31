//! What clients get of a server that has little room left.

use std::fmt::Write as _;

use oleaph_doors::{Load, Store};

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
            .take_while(|told| *told == "parsed, idle")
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
        assert_eq!(short(&client.sql(&rows(400_000)).await), sent(400_000));
        assert_eq!(client.sql(&rows(600_000)).await, "error 53200, idle");

        // Those of a portal count until they are sent, or it is forgotten.
        let bound = |name: &str| {
            let asks = Asks::default().parse("", &rows(200_000), &[]);
            asks.bind((name, ""), &[])
        };
        assert_eq!(client.sql("BEGIN").await, "BEGIN, within");
        let asks = bound("a").execute("a", 0).sync();
        let told = "parsed, bound, (<200000>), SELECT 1, within";
        assert_eq!(short(&client.told(asks).await), told);
        assert!(left(&store) > 500_000, "it was sent");
        for name in ["b", "c"] {
            let cursor = format!("DECLARE {name} CURSOR FOR {}", rows(200_000));
            assert_eq!(client.sql(&cursor).await, "DECLARE CURSOR, within");
        }
        let cursor = format!("DECLARE d CURSOR FOR {}", rows(200_000));
        assert_eq!(client.sql(&cursor).await, "error 53200, failed");
        assert_eq!(client.sql("ROLLBACK").await, "ROLLBACK, idle");
        assert!(left(&store) > 500_000);
        assert_eq!(short(&client.sql(&rows(400_000)).await), sent(400_000));
    });
}

//= docs/protection.md#memory-for-requests
//# A statement of PostgreSQL that finds more rows than there is room for
//# fails with `53200`, unless it has changed something for good.
#[test]
fn a_change_that_is_made_is_told_of_however_little_room_there_is() {
    over(4, async |server| {
        let (_store, load) = megabyte();
        let mut client = Client::within(server, load).await;
        let made = client.sql("CREATE TABLE t (k INT PRIMARY KEY, v TEXT)");
        assert_eq!(made.await, "CREATE TABLE, idle");
        let add =
            |key| format!("INSERT INTO t VALUES ({key}, repeat('x', 600000)) RETURNING v AS a");
        let told = "gives [a:25], (<600000>), INSERT 0 1, idle";
        assert_eq!(short(&client.sql(&add(1)).await), told);
        let copied = client.sql(&format!("COPY ({}) TO STDOUT", add(3))).await;
        assert!(copied.ends_with("all, COPY 1, idle"), "{}", short(&copied));
        // One that others came with is not made yet, and is not then.
        let both = client.sql(&format!("{}; SELECT 1", add(2))).await;
        assert_eq!(both, "error 53200, idle");
        let count = client.sql("SELECT count(*) AS a FROM t").await;
        assert_eq!(count, "gives [a:20], (2), SELECT 1, idle");
        let out = client.sql("COPY t (v) TO STDOUT").await;
        assert_eq!(out, "error 53200, idle");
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
            let pieces = std::iter::repeat_n(letters(60_000), count);
            pieces.fold(asks, Asks::copied).copied_all()
        };
        let fit = client.told(rows(2)).await;
        assert!(fit.ends_with("COPY 1, idle"), "{fit}");
        let unfit = client.told(rows(4)).await;
        assert!(unfit.ends_with("error 53200, idle"), "{unfit}");
        let crowded = client.told_amid(rows(9)).await;
        assert!(crowded.ends_with("error 53200, idle"), "{crowded}");
        // The next pieces find no room either, before they are looked at.
        assert_eq!(client.until(b'Z').await, "error 53200, left");
        assert_eq!(left(&store), 1 << 19);
    });
}
