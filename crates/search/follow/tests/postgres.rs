//! Tables of a real `PostgreSQL`, followed while either side stops.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

#[path = "postgres/server.rs"]
mod server;
#[path = "postgres/shelf.rs"]
mod shelf;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::Duration;

use oleaph_follow::{Source, State, Status, follow, removal};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use server::Server;
use shelf::Shelf;

/// The longest that anything may take.
const LONG: Duration = Duration::from_secs(30);

/// Following a table, until it drops.
struct Follower {
    task: JoinHandle<()>,
    status: watch::Receiver<Status>,
}

impl Follower {
    fn new(source: &Source, shelf: &Shelf) -> Self {
        let (told, status) = watch::channel(Status::default());
        let (source, shelf) = (source.clone(), shelf.clone());
        let task = tokio::spawn(async move { follow(&source, &shelf, &told).await });
        Self { task, status }
    }

    /// Waits until its status is as `wanted`.
    async fn until(&mut self, wanted: impl Fn(&Status) -> bool + Send + Sync) -> Status {
        let ends = |status: &Status| wanted(status) || is_failing(status);
        let reached = async { self.status.wait_for(ends).await.unwrap().clone() };
        if let Ok(status) = tokio::time::timeout(LONG, reached).await {
            assert!(wanted(&status), "{status:?}");
            return status;
        }
        panic!("{:?}", self.status.borrow())
    }

    /// Waits until the documents of `place` are `wanted`, and nothing fails
    /// before.
    async fn fill(&self, place: &Shelf, wanted: impl Fn() -> BTreeMap<String, String> + Sync) {
        let mut progress = self.status.clone();
        tokio::select! {
            () = until(place, wanted) => {}
            failed = progress.wait_for(is_failing) => panic!("{:?}", *failed.unwrap()),
        }
    }

    async fn error(&mut self) -> String {
        let State::Failing { error } = self.until(is_failing).await.state else {
            panic!("it works");
        };
        error
    }
}

const fn is_failing(status: &Status) -> bool {
    matches!(status.state, State::Failing { .. })
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The table `t` of `server`, with `rest` more of the source.
fn source(server: &Server, rest: &str) -> Source {
    at(&server.address("owner"), rest)
}

fn at(address: &str, rest: &str) -> Source {
    let text = format!(r#"{{"i": {{"postgres": "{address}", "table": "t"{rest}}}}}"#);
    Source::read_all(&text).unwrap().remove("i").unwrap()
}

/// Waits until the documents of `shelf` are `wanted`.
async fn until(shelf: &Shelf, wanted: impl Fn() -> BTreeMap<String, String> + Sync) {
    let same = async {
        let mut changed = shelf.watch();
        while wanted() != shelf.documents() {
            changed.changed().await.unwrap();
        }
    };
    if tokio::time::timeout(LONG, same).await.is_err() {
        let (wanted, there) = (wanted(), shelf.documents());
        let differs = |(id, document): &(&String, &String)| there.get(*id) != Some(*document);
        let missing: Vec<_> = wanted.iter().filter(differs).take(3).collect();
        let is_left = |(id, _): &(&String, &String)| !wanted.contains_key(*id);
        let left: Vec<_> = there.iter().filter(is_left).take(3).collect();
        panic!("missing {missing:?}, left {left:?}");
    }
}

fn map(documents: &[(&str, &str)]) -> BTreeMap<String, String> {
    let owned = |&(id, json): &(&str, &str)| (id.to_owned(), json.to_owned());
    documents.iter().map(owned).collect()
}

/// What `query` answers: ids, and documents.
fn rows(server: &Server, query: &str) -> BTreeMap<String, String> {
    let answer = server.ask(query);
    let rows = answer.lines().map(|line| line.split_once('|').unwrap());
    rows.map(|(id, json)| (id.to_owned(), json.to_owned()))
        .collect()
}

/// A program that reads the log of `slot`, whose publication has its name.
fn reading(server: &Server, slot: &str) -> Command {
    let published = format!("publication_names={slot}");
    let address = server.address("owner");
    let mut command = server.command(
        "pg_recvlogical",
        [
            "--start",
            "--no-loop",
            "-d",
            &address,
            "-S",
            slot,
            "-o",
            "proto_version=1",
            "-o",
            &published,
            "-f",
            "/dev/null",
        ],
    );
    let _same = command.stderr(Stdio::null());
    command
}

/// Rows of `(id int, name text)` as documents.
const NAMED: &str = "SELECT id, format('{\"id\":%s,\"name\":\"%s\"}', id, name) FROM t";

//= docs/search-engine.md#from-postgresql
//# All rows are copied first, without a lock, and then every change
#[tokio::test(flavor = "multi_thread")]
async fn rows_are_copied_and_changes_follow() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell(
        "CREATE TYPE mood AS ENUM ('ok', 'sad');;
         CREATE DOMAIN price AS numeric(10, 2);;
         CREATE TABLE t (id bigint PRIMARY KEY, ok bool, cost price, tags text[], moods mood[],
                         doc jsonb, raw bytea, at timestamptz, long text);;
         ALTER TABLE t ALTER long SET STORAGE EXTERNAL;;
         INSERT INTO t VALUES (1, true, 1.5, '{a,\"b c\",NULL}', '{ok,sad}', '{\"a\": [1]}', '\\x00',
                               '2026-01-02 03:04:05+09', repeat('x', 5000));;
         INSERT INTO t VALUES (2)",
    );
    let shelf = Shelf::default();
    let mut follower = Follower::new(&source(&server, ""), &shelf);
    let long = "x".repeat(5000);
    let one = format!(
        r#"{{"id":1,"ok":true,"cost":1.50,"tags":["a","b c",null],"moods":["ok","sad"],"doc":{{"a": [1]}},"at":"2026-01-01 18:04:05+00","long":"{long}"}}"#
    );
    let none = |id: u32| {
        format!(
            r#"{{"id":{id},"ok":null,"cost":null,"tags":null,"moods":null,"doc":null,"at":null,"long":null}}"#
        )
    };
    follower
        .fill(&shelf, || map(&[("1", &one), ("2", &none(2))]))
        .await;
    let status = follower
        .until(|status| status.state == State::Following)
        .await;
    assert_eq!((status.copied, status.skipped), (2, 0));
    let advice = status.advice.unwrap();
    assert!(advice.contains("max_slot_wal_keep_size"), "{advice}");

    // The long value does not change and is not told.
    server.tell("UPDATE t SET ok = false WHERE id = 1;; INSERT INTO t VALUES (3);; DELETE FROM t WHERE id = 2");
    let one = one.replace("\"ok\":true", "\"ok\":false");
    follower
        .fill(&shelf, || map(&[("1", &one), ("3", &none(3))]))
        .await;
    // Nor is it where the key changes, under which it is not known.
    server.tell("UPDATE t SET id = 4 WHERE id = 1;; UPDATE t SET id = 5 WHERE id = 3");
    let four = one.replace("\"id\":1", "\"id\":4");
    follower
        .fill(&shelf, || map(&[("4", &four), ("5", &none(5))]))
        .await;
    // Nor within one transaction.
    server.tell("INSERT INTO t (id, long) VALUES (6, repeat('x', 5000)); UPDATE t SET ok = true WHERE id = 6");
    let six = none(6)
        .replace("\"ok\":null", "\"ok\":true")
        .replace("\"long\":null", &format!("\"long\":\"{long}\""));
    follower
        .fill(&shelf, || {
            map(&[("4", &four), ("5", &none(5)), ("6", &six)])
        })
        .await;
    assert_eq!(follower.until(|now| now.changes >= 7).await.changes, 7);

    server.tell("BEGIN; INSERT INTO t VALUES (7); TRUNCATE t; INSERT INTO t VALUES (8); COMMIT");
    follower.fill(&shelf, || map(&[("8", &none(8))])).await;

    // All of the log is told to be done, so the database lets go of it.
    let rested = follower.until(|now| now.behind == 0).await;
    assert_eq!(rested.state, State::Following);
    server.until("NOT EXISTS (SELECT FROM pg_replication_slots WHERE confirmed_flush_lsn < pg_current_wal_lsn())");

    // What it says removes all that was made.
    drop(follower);
    server.until("NOT EXISTS (SELECT FROM pg_replication_slots WHERE active)");
    server.tell(&removal(&shelf.record().unwrap()).unwrap());
    let left = "SELECT (SELECT count(*) FROM pg_replication_slots) + (SELECT count(*) FROM pg_publication)";
    assert_eq!(server.ask(left), "0");
}

//= docs/search-engine.md#from-postgresql
//# A new column, or a change to this file, is copied by itself.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_is_asked_for_is_shown() {
    let Some(server) = Server::start("max_slot_wal_keep_size = 1GB") else {
        return;
    };
    server.tell(
        "CREATE TABLE t (shop text, no int, name text, hidden bool, PRIMARY KEY (shop, no));;
         INSERT INTO t VALUES ('a', 1, 'one', false), ('a', 2, 'two', true)",
    );
    let shelf = Shelf::default();
    let named = source(
        &server,
        r#", "columns": ["name"], "where": "NOT hidden OR no = 9""#,
    );
    let mut follower = Follower::new(&named, &shelf);
    let document = |shop: &str, no: u32, name: &str| {
        let id = format!(r#"["{shop}","{no}"]"#);
        let quoted = id.replace('"', "\\\"");
        let json = format!(r#"{{"id":"{quoted}","shop":"{shop}","no":{no},"name":"{name}"}}"#);
        (id, json)
    };
    let all =
        |documents: &[(String, String)]| documents.iter().cloned().collect::<BTreeMap<_, _>>();
    follower
        .fill(&shelf, || all(&[document("a", 1, "one")]))
        .await;
    assert_eq!(
        follower
            .until(|status| status.state == State::Following)
            .await
            .advice,
        None
    );
    server.tell("UPDATE t SET hidden = NOT hidden;; INSERT INTO t VALUES ('b\"', 3, 'x', true), ('b', 4, 'x', false)");
    follower
        .fill(&shelf, || {
            all(&[document("a", 2, "two"), document("b", 4, "x")])
        })
        .await;
    server.tell("DELETE FROM t WHERE no > 2;; UPDATE t SET shop = 'c' WHERE no = 2");
    follower
        .fill(&shelf, || all(&[document("c", 2, "two")]))
        .await;
    // Of a change of what is not shown, nobody hears.
    let changes = shelf.changes();
    server.tell("ALTER TABLE t ADD unseen int;; UPDATE t SET unseen = 1;; UPDATE t SET name = 'z' WHERE no = 2");
    follower
        .fill(&shelf, || all(&[document("c", 2, "z")]))
        .await;
    assert_eq!(shelf.changes(), changes + 1);
    drop(follower);

    // Another condition is another set of rows, by the same slot.
    let slot = server.ask("SELECT slot_name FROM pg_replication_slots");
    let next = Follower::new(&source(&server, r#", "where": "hidden""#), &shelf);
    let id = r#"["a","1"]"#;
    let json = r#"{"id":"[\"a\",\"1\"]","shop":"a","no":1,"name":"one","hidden":true,"unseen":1}"#;
    next.fill(&shelf, || map(&[(id, json)])).await;
    assert_eq!(
        server.ask("SELECT slot_name FROM pg_replication_slots"),
        slot
    );
}

//= docs/search-engine.md#from-postgresql
//# A new column, or a change to this file, is copied by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_that_is_altered_is_copied_again() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell("CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t SELECT n, 'n' || n FROM generate_series(1, 5000) n");
    let shelf = Shelf::default();
    let ours = source(&server, "");
    let mut follower = Follower::new(&ours, &shelf);
    follower.fill(&shelf, || rows(&server, NAMED)).await;
    let _following = follower
        .until(|status| status.state == State::Following)
        .await;
    // The first row that changes says that the others are not as they were.
    server.tell("ALTER TABLE t ADD more int DEFAULT 7;; INSERT INTO t VALUES (0, 'new', 8)");
    let with_more = NAMED.replace("}', id, name", ",\"more\":%s}', id, name, more");
    follower.fill(&shelf, || rows(&server, &with_more)).await;
    // What it was told to read is gone, which it has to find out by failing.
    server.tell("ALTER TABLE t DROP more;; UPDATE t SET name = 'last' WHERE id = 0");
    until(&shelf, || rows(&server, NAMED)).await;
    // The key has another type: documents may be called otherwise.
    server.tell(
        "ALTER TABLE t ALTER id TYPE text USING 'k' || id;; DELETE FROM t WHERE length(id) > 3",
    );
    let texts = NAMED.replace("\"id\":%s", "\"id\":\"%s\"");
    until(&shelf, || rows(&server, &texts)).await;
    // Another table of its name.
    drop(follower);
    server.tell("DROP TABLE t;; CREATE TABLE t (id text PRIMARY KEY, name text);; INSERT INTO t VALUES ('k1', 'other')");
    let next = Follower::new(&ours, &shelf);
    next.fill(&shelf, || map(&[("k1", r#"{"id":"k1","name":"other"}"#)]))
        .await;
    let made =
        "SELECT (SELECT count(*) FROM pg_replication_slots), (SELECT count(*) FROM pg_publication)";
    assert_eq!(server.ask(made), "1|1", "the old ones are gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slot_that_another_still_has_is_waited_for() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell("CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t VALUES (1, 'a')");
    let shelf = Shelf::default();
    let ours = source(&server, "");
    let mut follower = Follower::new(&ours, &shelf);
    let _following = follower
        .until(|status| status.state == State::Following)
        .await;
    drop(follower);
    let held = "(SELECT bool_or(active) FROM pg_replication_slots)";
    server.until(&format!("NOT {held}"));
    // Another reads the log, and does not leave yet.
    let slot = server.ask("SELECT slot_name FROM pg_replication_slots");
    let mut other = reading(&server, &slot).spawn().unwrap();
    server.until(held);
    let mut next = Follower::new(&ours, &shelf);
    server.tell("INSERT INTO t VALUES (2, 'b');; SELECT pg_sleep(1)");
    assert_eq!(next.status.borrow().state, State::Starting);
    other.kill().unwrap();
    assert!(!other.wait().unwrap().success());
    next.fill(&shelf, || rows(&server, NAMED)).await;
    let _again = next.until(|status| status.state == State::Following).await;
    drop(next);
    server.until(&format!("NOT {held}"));
    // One who stays is told of.
    let mut staying = reading(&server, &slot).spawn().unwrap();
    server.until(held);
    let error = Follower::new(&ours, &shelf).error().await;
    assert!(error.contains(&slot), "{error}");
    assert!(error.contains("55006"), "{error}");
    staying.kill().unwrap();
    assert!(!staying.wait().unwrap().success());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_database_is_copied_and_the_one_before_is_told_of() {
    let Some(server) = Server::start("max_slot_wal_keep_size = 1GB") else {
        return;
    };
    let table = "CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t VALUES";
    server.tell(&format!("{table} (1, 'a'), (2, 'b')"));
    let shelf = Shelf::default();
    let address = server.address("owner");
    let mut follower = Follower::new(&at(&address, ""), &shelf);
    let status = follower
        .until(|status| status.state == State::Following)
        .await;
    assert_eq!(status.advice, None);
    drop(follower);
    let slot = server.ask("SELECT slot_name FROM pg_replication_slots");
    server.tell("CREATE DATABASE next");
    server.tell(&format!("\\c next;;{table} (2, 'b'), (3, 'c')"));
    let (machine, _) = address.rsplit_once('/').unwrap();
    let mut next = Follower::new(&at(&format!("{machine}/next"), ""), &shelf);
    let documents = [
        ("2", r#"{"id":2,"name":"b"}"#),
        ("3", r#"{"id":3,"name":"c"}"#),
    ];
    next.fill(&shelf, || map(&documents)).await;
    let there = next.until(|now| now.state == State::Following).await;
    let advice = there.advice.unwrap();
    assert!(advice.contains(&slot), "{advice}");
    assert_eq!(server.ask("SELECT count(*) FROM pg_replication_slots"), "2");
}

//= docs/search-engine.md#from-postgresql
//# after a longer stop, everything is compared again
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_slot_is_made_again_and_what_is_gone_is_removed() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell("CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t SELECT n, 'n' || n FROM generate_series(1, 3000) n");
    let shelf = Shelf::default();
    let ours = source(&server, "");
    let mut follower = Follower::new(&ours, &shelf);
    let _following = follower
        .until(|status| status.state == State::Following)
        .await;
    drop(follower);
    // It crashes, so whoever read the log is gone.
    server.crash();
    server.resume();
    server.tell(
        "SELECT pg_drop_replication_slot(slot_name) FROM pg_replication_slots;;
         DELETE FROM t WHERE id % 3 = 0;; UPDATE t SET name = 'x' WHERE id % 6 = 1",
    );
    let changes = shelf.changes();
    let mut later = Follower::new(&ours, &shelf);
    later.fill(&shelf, || rows(&server, NAMED)).await;
    assert_eq!(
        shelf.changes(),
        changes + 1500,
        "what is as it was is left alone"
    );
    let _again = later.until(|status| status.state == State::Following).await;
    server.tell("INSERT INTO t VALUES (0, 'new')");
    later.fill(&shelf, || rows(&server, NAMED)).await;
}

/// Changes at random, of which some are held open and some are undone.
const CHURN: &str = "DO $$
    DECLARE v int;
    BEGIN
        FOR i IN 1..150 LOOP
            FOR j IN 1..(1 + random() * 5)::int LOOP
                v := (random() * 3000)::int;
                CASE (random() * 5)::int
                    WHEN 0 THEN DELETE FROM t WHERE id = v;
                    WHEN 1 THEN UPDATE t SET id = id + 3000 WHERE id = v
                        AND NOT EXISTS (SELECT FROM t o WHERE o.id = v + 3000);
                    WHEN 2 THEN UPDATE t SET n = t.n + 1 WHERE id = v;
                    ELSE INSERT INTO t VALUES (v, i, repeat(md5(random()::text), 100))
                        ON CONFLICT (id) DO UPDATE SET n = i, long = excluded.long;
                END CASE;
            END LOOP;
            PERFORM pg_sleep(random() * 0.01);
            IF random() < 0.1 THEN ROLLBACK; ELSE COMMIT; END IF;
        END LOOP;
    END $$";

//= docs/search-engine.md#from-postgresql
//# Either side may stop at any time. It goes on where it was, and the
//# documents end up the same as the rows.
#[tokio::test(flavor = "multi_thread")]
async fn whichever_side_stops_the_documents_end_as_the_rows() {
    let Some(server) = Server::start("deadlock_timeout = 50ms") else {
        return;
    };
    server.tell(
        "CREATE TABLE t (id int PRIMARY KEY, n int, long text);;
         ALTER TABLE t ALTER long SET STORAGE EXTERNAL;;
         INSERT INTO t SELECT n, 0, repeat(md5(n::text), 100) FROM generate_series(1, 3000) n",
    );
    let shelf = Shelf::default();
    let ours = source(&server, "");
    for round in 0..14 {
        let follower = Follower::new(&ours, &shelf);
        let churning: Vec<_> = (0..3)
            .map(|_| {
                let mut churn = server.asking(CHURN);
                churn
                    .stderr(Stdio::null())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        server.tell(&format!("SELECT pg_sleep(0.06 + 0.067 * {})", round % 9));
        if round % 3 == 2 {
            server.crash();
            server.resume();
            server.tell("SELECT pg_sleep(0.3)");
        }
        if round == 6 {
            server.tell("TRUNCATE t");
        }
        drop(follower);
        for mut churn in churning {
            // One whose changes met another's is undone, which is as good.
            let _ended = churn.wait().unwrap();
        }
    }
    let _follower = Follower::new(&ours, &shelf);
    let all = "SELECT id, format('{\"id\":%s,\"n\":%s,\"long\":\"%s\"}', id, n, long) FROM t";
    until(&shelf, || rows(&server, all)).await;
    assert!(shelf.documents().len() > 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_others_do_not_see_yet_is_not_undone() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell("CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t VALUES (1, 'old'), (2, 'gone')");
    let shelf = Shelf::default();
    let ours = source(&server, "");
    let mut follower = Follower::new(&ours, &shelf);
    follower.fill(&shelf, || rows(&server, NAMED)).await;
    let _following = follower
        .until(|status| status.state == State::Following)
        .await;
    // From now on, whoever commits waits for a standby that never comes: it
    // is in the log, and nobody sees it.
    server.tell("ALTER SYSTEM SET synchronous_standby_names = 'nobody';; SELECT pg_reload_conf()");
    // The server reads that anew in its own time: whoever comes before does
    // not wait.
    let is_read = || server.ask("SHOW synchronous_standby_names") == "nobody";
    assert!((0..1000).any(|_| is_read()), "it was told to wait");
    let waiting = [
        "UPDATE t SET name = 'new' WHERE id = 1",
        "DELETE FROM t WHERE id = 2",
        "INSERT INTO t VALUES (3, 'more')",
    ]
    .map(|change| {
        server
            .asking(change)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    });
    let new = || {
        map(&[
            ("1", r#"{"id":1,"name":"new"}"#),
            ("3", r#"{"id":3,"name":"more"}"#),
        ])
    };
    follower.fill(&shelf, new).await;
    assert_eq!(server.ask("SELECT name FROM t WHERE id = 1"), "old");
    // Now all is read again, as it was before.
    drop(follower);
    let copied = |rows: u64| {
        move |status: &Status| status.copied >= rows && status.state == State::Following
    };
    let conditioned = source(&server, r#", "where": "id > 0""#);
    let mut later = Follower::new(&conditioned, &shelf);
    let _again = later.until(copied(2)).await;
    let behind = later
        .until(|status| status.changes >= 3 && status.behind > 0)
        .await;
    assert_eq!(behind.state, State::Following);
    assert!(behind.behind < 1 << 20, "{behind:?}");
    server.tell("SELECT pg_sleep(0.3)");
    // The log has the changes as they are, and is kept for one who comes
    // later.
    assert_ne!(
        server.ask("SELECT confirmed_flush_lsn = pg_current_wal_lsn() FROM pg_replication_slots"),
        "t"
    );
    server.tell("ALTER SYSTEM RESET synchronous_standby_names;; SELECT pg_reload_conf()");
    for mut change in waiting {
        assert!(change.wait().unwrap().success());
    }
    later.fill(&shelf, new).await;
    let _done = later.until(|status| status.behind == 0).await;
    assert_eq!(shelf.documents(), new());
}

#[tokio::test(flavor = "multi_thread")]
async fn who_enters_proves_it_over_tls() {
    let Some(server) = Server::start("ssl = off") else {
        return;
    };
    let certified = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    server.write("data/server.crt", &certified.cert.pem());
    server.write("data/server.key", &certified.signing_key.serialize_pem());
    server.write("root.crt", &certified.cert.pem());
    server.tell(
        "CREATE TABLE t (id int PRIMARY KEY, name text);; INSERT INTO t VALUES (1, 'a');;
         CREATE ROLE scram LOGIN REPLICATION SUPERUSER PASSWORD 'p@ss';;
         SET password_encryption = md5; CREATE ROLE hashed LOGIN REPLICATION SUPERUSER PASSWORD 'p@ss';;
         CREATE ROLE clear LOGIN REPLICATION SUPERUSER PASSWORD 'p@ss';;
         ALTER SYSTEM SET ssl = on",
    );
    let rules = "host all owner all trust\nhost all,replication scram all scram-sha-256\n\
                 host all,replication hashed all md5\nhost all,replication clear all password\n";
    server.write("data/pg_hba.conf", rules);
    server.tell("SELECT pg_reload_conf()");
    let root = server.path("root.crt").display().to_string();
    let entering = |user: &str, password: &str, rest: &str| {
        let who = format!("{user}{password}");
        at(&format!("{}?{rest}", server.address(&who)), "")
    };
    let trusted = format!("sslrootcert={root}");
    // Without TLS, a database offers one way to prove it less.
    for (user, rest) in [
        ("scram", trusted.as_str()),
        ("scram", ""),
        ("hashed", &trusted),
        ("clear", &trusted),
    ] {
        let shelf = Shelf::default();
        let follower = Follower::new(&entering(user, ":p%40ss", rest), &shelf);
        follower.fill(&shelf, || rows(&server, NAMED)).await;
    }
    for (password, rest, why) in [
        (
            ":wrong",
            trusted.as_str(),
            "failed for user \"scram\" (28P01)",
        ),
        ("", &trusted, "a password"),
        (":p%40ss", "sslmode=require", "certificate"),
    ] {
        let mut follower = Follower::new(&entering("scram", password, rest), &Shelf::default());
        let error = follower.error().await;
        assert!(error.contains(why), "{error}");
    }
    let mut follower = Follower::new(&entering("clear", ":p%40ss", ""), &Shelf::default());
    let error = follower.error().await;
    assert!(error.contains("without TLS"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publication_that_is_there_is_used_and_left() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell(
        "CREATE TABLE t (id int, name text, more int, PRIMARY KEY (id)) PARTITION BY RANGE (id);;
         CREATE TABLE low PARTITION OF t FOR VALUES FROM (0) TO (10);;
         CREATE TABLE high PARTITION OF t FOR VALUES FROM (10) TO (99);;
         CREATE TABLE other (id int PRIMARY KEY);;
         CREATE PUBLICATION p FOR TABLE t (id, name) WHERE (id <> 5), other WITH (publish_via_partition_root);;
         INSERT INTO t VALUES (1, 'a', 1), (5, 'b', 1), (11, 'c', 1)",
    );
    let shelf = Shelf::default();
    let ours = source(&server, r#", "publication": "p""#);
    let follower = Follower::new(&ours, &shelf);
    let shown = format!("{NAMED} WHERE id <> 5");
    follower.fill(&shelf, || rows(&server, &shown)).await;
    server.tell("INSERT INTO other VALUES (1);; UPDATE t SET id = id + 1;; TRUNCATE other");
    follower.fill(&shelf, || rows(&server, &shown)).await;
    drop(follower);
    // One of its own instead.
    let next = Follower::new(&source(&server, ""), &shelf);
    let whole = NAMED.replace("}', id, name", ",\"more\":%s}', id, name, more");
    next.fill(&shelf, || rows(&server, &whole)).await;
    assert_eq!(server.ask("SELECT count(*) FROM pg_publication"), "2");
    assert_eq!(server.ask("SELECT count(*) FROM pg_replication_slots"), "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_followed_is_told() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell(
        "CREATE TABLE t (id int PRIMARY KEY, name text);;
         CREATE TABLE keyless (id int);; CREATE VIEW seen AS SELECT 1 AS id;;
         CREATE TABLE silent (id int PRIMARY KEY);; ALTER TABLE silent REPLICA IDENTITY NOTHING;;
         CREATE PUBLICATION nameless FOR TABLE t (name)",
    );
    let table = |name: &str, rest: &str| {
        let address = server.address("owner");
        let text = format!(r#"{{"i": {{"postgres": "{address}", "table": "{name}"{rest}}}}}"#);
        Source::read_all(&text).unwrap().remove("i").unwrap()
    };
    for (name, rest, why) in [
        ("none", "", "is no table there"),
        ("keyless", "", "has no primary key"),
        ("seen", "", "is no table"),
        ("silent", "", "REPLICA IDENTITY"),
        ("t", r#", "columns": ["nome"]"#, "no column nome"),
        ("t", r#", "where": "nome = 1""#, "nome"),
        ("public.t", r#", "publication": "nameless""#, "primary key"),
        ("t", r#", "publication": "absent""#, "publication"),
    ] {
        let mut follower = Follower::new(&table(name, rest), &Shelf::default());
        let error = follower.error().await;
        assert!(error.contains(why), "{name}{rest}: {error}");
    }
    let shelf = Shelf::default();
    shelf.put("a", "{}");
    let mut follower = Follower::new(&table("t", ""), &shelf);
    let error = follower.error().await;
    assert!(error.contains("of no table"), "{error}");
    assert_eq!(shelf.documents(), map(&[("a", "{}")]));
}

//= docs/search-engine.md#from-postgresql
//# rows that make no document, which `skipped` counts
#[tokio::test(flavor = "multi_thread")]
async fn a_row_that_no_document_can_be_is_counted() {
    let Some(server) = Server::start("") else {
        return;
    };
    server.tell("CREATE TABLE t (id text PRIMARY KEY, name text);; INSERT INTO t VALUES ('', 'a'), ('b', 'b')");
    let shelf = Shelf::default();
    let mut follower = Follower::new(&source(&server, ""), &shelf);
    let status = follower
        .until(|status| status.state == State::Following)
        .await;
    assert_eq!((status.copied, status.skipped), (2, 1));
    assert_eq!(shelf.documents(), map(&[("b", r#"{"id":"b","name":"b"}"#)]));
}
