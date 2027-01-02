//! What a client may do by what it showed.

use std::num::NonZeroU32;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey};
use oleaph_doors::senders::{Act, Senders};
use oleaph_passes::{Pass, Password, Passwords};
use oleaph_storage::Deadline;

use super::{After, Connection, Server, one};
use crate::connection::{Databases, Guests, Known, Standing};
use crate::frame::{Request, words};
use crate::keyspace::memory::Memory;
use crate::reply::Reply;

const WRONG: &str = "-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const UNKNOWN: &str = "-NOAUTH Authentication required.\r\n";
const CLOSED: &str = "-NOPERM this user has no rights to this database\r\n";
const READER: &str = "-NOPERM this user may only read this database\r\n";

/// Databases 0 and 2.
fn two() -> Databases<Memory> {
    let two = NonZeroU32::MIN.saturating_add(1);
    Databases::new(Memory::default()).numbered(two, Memory::default())
}

/// The passwords of `lines`, each `<name> <space> read|write <password>`.
fn passwords(lines: &[&str]) -> Passwords {
    let lines = lines.iter().map(|line| {
        let (may, password) = line.rsplit_once(' ').unwrap();
        let digest = Password::from(password.as_bytes().to_vec()).digest();
        format!("{may} {digest}\n")
    });
    lines.collect::<String>().parse().unwrap()
}

/// Those who know a password of `lines`, where database 0 is the space
/// `default` and database 2 is `notes`.
fn known(lines: &[&str]) -> Known {
    let spaces = [(0, "default"), (2, "notes")];
    let known = Known::of(spaces.map(|(number, name)| (number, name.to_owned())));
    known.renew(passwords(lines));
    known
}

fn shown(connection: &Connection<'_, Memory>, reply: &Reply) -> String {
    let mut out = Vec::new();
    reply.encode(connection.protocol(), &mut out);
    String::from_utf8(out).unwrap()
}

/// What `connection` replies to `line`.
fn told(connection: &mut Connection<'_, Memory>, line: &str) -> String {
    let reply = one(connection, line);
    shown(connection, &reply)
}

fn said(connection: &mut Connection<'_, Memory>, lines: &[(&str, &str)]) {
    for (line, expected) in lines {
        assert_eq!(told(connection, line), *expected, "{line}");
    }
}

//= docs/redis.md#say-who-may-connect
//# A client that has not shown one is told `NOAUTH` to everything.
#[test]
fn a_client_does_nothing_until_it_shows_who_it_is() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&["shop default write sesame"]));
    let mut client = databases
        .connect(&server, 1)
        .standing(Standing::of(&guests, None));
    for line in [
        "PING",
        "GET k",
        "SET k v",
        "SELECT 0",
        "INFO",
        "MULTI",
        "SUBSCRIBE news",
        "PUBLISH news hi",
        "SCRIPT LOAD 'return 1'",
        "CLIENT SETNAME me",
    ] {
        assert_eq!(told(&mut client, line), UNKNOWN, "{line}");
    }
    assert!(told(&mut client, "HELLO 3").starts_with("-NOAUTH HELLO must be called"));
    said(
        &mut client,
        &[
            ("RESET", "+RESET\r\n"),
            ("AUTH sesame", "+OK\r\n"),
            ("SET k v", "+OK\r\n"),
            // What it is now stays when it shows what is not good.
            ("AUTH open", WRONG),
            ("GET k", "$1\r\nv\r\n"),
            ("RESET", "+RESET\r\n"),
            ("GET k", UNKNOWN),
            ("QUIT", "+OK\r\n"),
        ],
    );
}

#[test]
fn a_password_is_its_users_who_may_say_so_or_not() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&[
        "shop default write sesame",
        "report default read poppy",
    ]));
    for (line, expected) in [
        ("AUTH sesame", "+OK\r\n"),
        ("AUTH default sesame", "+OK\r\n"),
        ("AUTH shop sesame", "+OK\r\n"),
        ("AUTH report sesame", WRONG),
        ("AUTH Shop sesame", WRONG),
        ("AUTH shop poppy", WRONG),
        ("AUTH shop ''", WRONG),
        ("HELLO 2 AUTH shop poppy SETNAME me", WRONG),
    ] {
        let standing = Standing::of(&guests, None);
        let mut client = databases.connect(&server, 1).standing(standing);
        assert_eq!(told(&mut client, line), expected, "{line}");
        let goes_on = if expected == WRONG {
            UNKNOWN
        } else {
            "+PONG\r\n"
        };
        assert_eq!(told(&mut client, "PING"), goes_on, "after {line}");
    }
    let standing = Standing::of(&guests, None);
    let mut client = databases.connect(&server, 1).standing(standing);
    let hello = told(&mut client, "HELLO 3 AUTH default poppy SETNAME me");
    assert!(hello.starts_with("%7\r\n"), "{hello}");
    assert_eq!(told(&mut client, "CLIENT GETNAME"), "$2\r\nme\r\n");
}

#[test]
fn where_nobody_is_asked_a_password_is_refused_as_in_redis() {
    let (databases, server) = (two(), Server::default());
    let standing = Standing::of(&Guests::Anyone, None);
    let mut client = databases.connect(&server, 1).standing(standing);
    for line in ["AUTH sesame", "HELLO 3 AUTH default sesame", "AUTH a b"] {
        let refused = told(&mut client, line);
        let why = "-ERR AUTH <password> called without any password configured";
        assert!(refused.starts_with(why), "{refused}");
    }
    assert_eq!(told(&mut client, "SET k v"), "+OK\r\n", "however often");
}

//= docs/redis.md#say-who-may-connect
//# After three in a row that are not good, its connection closes.
#[test]
fn who_shows_what_is_not_good_three_times_is_left() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&["shop default write sesame"]));
    let standing = || Standing::of(&guests, None);
    let run = |lines: &[&str]| -> Vec<After> {
        let mut client = databases.connect(&server, 1).standing(standing());
        let requests = lines
            .iter()
            .map(|line| crate::read(Request::new(words(line.as_bytes()).unwrap())));
        let ran = client.run_all(requests.collect()).now_or_never();
        ran.unwrap().into_iter().map(|(_, after)| after).collect()
    };
    let before = Senders::here().tally(Act::Failure).all();
    let (open, close) = (After::Open, After::Close);
    let all = run(&["AUTH a", "AUTH b", "HELLO 3 AUTH c d", "AUTH sesame"]);
    assert_eq!(all, [open, open, close], "nothing more is read");
    let after = Senders::here().tally(Act::Failure).all();
    assert!(after >= before + 3, "it goes on record");
    let none = run(&["AUTH a", "AUTH b", "AUTH sesame", "AUTH a", "AUTH b"]);
    assert_eq!(none, [open; 5], "not in a row");
}

/// Commands that change nothing.
const READS: [&str; 24] = [
    "GET {k}",
    "MGET {k} {k}none",
    "EXISTS {k}",
    "STRLEN {k}",
    "TYPE {k}h",
    "TTL {k}",
    "GETEX {k}",
    "HGET {k}h f",
    "HGETALL {k}h",
    "LLEN {k}l",
    "LRANGE {k}l 0 -1",
    "LPOS {k}l a",
    "SMEMBERS {k}s",
    "SISMEMBER {k}s a",
    "ZRANGE {k}z 0 -1",
    "ZSCORE {k}z a",
    "KEYS *",
    "SCAN 0",
    "WATCH {k}",
    "UNWATCH",
    "TIME",
    "SUBSCRIBE news",
    "UNSUBSCRIBE news",
    "PUBSUB NUMPAT",
];

/// Commands that change something, or may.
const WRITES: [&str; 33] = [
    "SET {k} w",
    "SET {k} w NX",
    "SETNX {k}new w",
    "MSET {k} w {k}new w",
    "GETSET {k} w",
    "GETDEL {k}",
    "GETEX {k} EX 10",
    "APPEND {k} w",
    "INCR {k}n",
    "DEL {k}",
    "DEL {k} {k}h",
    "EXPIRE {k} 10",
    "PERSIST {k}",
    "HSET {k}h g 2",
    "HDEL {k}h f",
    "HINCRBY {k}h f 1",
    "RPUSH {k}l c",
    "LPOP {k}l",
    "LMOVE {k}l {k}l LEFT RIGHT",
    "BLPOP {k}l 1",
    "BLPOP {k}none 1",
    "SADD {k}s c",
    "SREM {k}s a",
    "SPOP {k}s",
    "SMOVE {k}s {k}t a",
    "SINTERSTORE {k}t {k}s",
    "ZADD {k}z 2 b",
    "ZINCRBY {k}z 1 a",
    "ZREM {k}z a",
    "EVAL 'return 1' 0",
    "SCRIPT FLUSH",
    "FUNCTION FLUSH",
    "PUBLISH news hi",
];

//= docs/redis.md#say-who-may-connect
//# `read` lets it read, and change nothing.
#[test]
fn a_reader_reads_everything_and_changes_nothing() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&[
        "shop default write sesame",
        "report default read poppy",
    ]));
    let standing = || Standing::of(&guests, None);
    let mut writer = databases.connect(&server, 1).standing(standing());
    said(
        &mut writer,
        &[
            ("AUTH sesame", "+OK\r\n"),
            ("SET {k} v", "+OK\r\n"),
            ("HSET {k}h f 1", ":1\r\n"),
            ("RPUSH {k}l a b", ":2\r\n"),
            ("SADD {k}s a b", ":2\r\n"),
            ("ZADD {k}z 1 a", ":1\r\n"),
        ],
    );
    let keys = || databases.get(0).unwrap().keys();
    let held = keys();
    let mut reader = databases.connect(&server, 2).standing(standing());
    assert_eq!(told(&mut reader, "AUTH poppy"), "+OK\r\n");
    for line in READS {
        let reply = told(&mut reader, line);
        assert!(!reply.starts_with('-'), "{line}: {reply}");
    }
    for line in WRITES {
        assert_eq!(told(&mut reader, line), READER, "{line}");
    }
    assert_eq!(keys(), held, "nothing changed");
    // Nor together with what it may.
    said(
        &mut reader,
        &[
            ("MULTI", "+OK\r\n"),
            ("GET {k}", "+QUEUED\r\n"),
            ("SET {k} w", "+QUEUED\r\n"),
            ("EXEC", READER),
            ("MULTI", "+OK\r\n"),
            ("GET {k}", "+QUEUED\r\n"),
            ("EXEC", "*1\r\n$1\r\nv\r\n"),
        ],
    );
    let pipeline = ["GET {k}", "SET {k} w", "GET {k}"];
    let requests = pipeline.map(|line| crate::read(Request::new(words(line.as_bytes()).unwrap())));
    let replies = reader.run_all(requests.into()).now_or_never().unwrap();
    let replies: Vec<_> = replies
        .iter()
        .map(|(reply, _)| shown(&reader, reply))
        .collect();
    assert_eq!(replies, ["$1\r\nv\r\n", READER, "$1\r\nv\r\n"]);
    assert_eq!(keys(), held, "nothing changed");
}

//= docs/redis.md#say-who-may-connect
//# Each line opens one space
#[test]
fn a_password_opens_the_databases_of_its_lines_alone() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&[
        "notes notes write sesame",
        "both default read poppy",
        "both notes write poppy",
    ]));
    let standing = || Standing::of(&guests, None);
    let mut notes = databases.connect(&server, 1).standing(standing());
    said(
        &mut notes,
        &[
            ("AUTH sesame", "+OK\r\n"),
            ("PING", "+PONG\r\n"),
            ("GET k", CLOSED),
            ("SET k v", CLOSED),
            ("KEYS *", CLOSED),
            ("SCAN 0", CLOSED),
            ("WATCH k", CLOSED),
            ("BLPOP k 1", CLOSED),
            ("EVAL_RO 'return 1' 0", CLOSED),
            // Those are of all databases, and go by the first.
            ("SUBSCRIBE news", CLOSED),
            ("PSUBSCRIBE *", CLOSED),
            ("PUBSUB CHANNELS", CLOSED),
            ("PUBLISH news hi", CLOSED),
            ("SELECT 2", "+OK\r\n"),
            ("SET k v", "+OK\r\n"),
            ("PUBLISH news hi", CLOSED),
        ],
    );
    let mut both = databases.connect(&server, 2).standing(standing());
    said(
        &mut both,
        &[
            ("AUTH both poppy", "+OK\r\n"),
            ("SET k v", READER),
            ("GET k", "$-1\r\n"),
            (
                "SUBSCRIBE news",
                "*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n",
            ),
            (
                "UNSUBSCRIBE",
                "*3\r\n$11\r\nunsubscribe\r\n$4\r\nnews\r\n:0\r\n",
            ),
            ("PUBLISH news hi", READER),
            ("SELECT 2", "+OK\r\n"),
            ("SET k w", "+OK\r\n"),
        ],
    );
}

#[test]
fn nobody_hears_when_a_key_that_is_closed_to_them_changes() {
    let two = NonZeroU32::MIN.saturating_add(1);
    let databases = Databases::new(Memory::telling_changes());
    let (databases, server) = (
        databases.numbered(two, Memory::telling_changes()),
        Server::default(),
    );
    let guests = Guests::Known(known(&["notes notes write sesame"]));
    let mut client = databases
        .connect(&server, 1)
        .standing(Standing::of(&guests, None));
    let _hello = told(&mut client, "HELLO 3 AUTH notes sesame");
    said(
        &mut client,
        &[("CLIENT TRACKING ON", "+OK\r\n"), ("GET k", CLOSED)],
    );
    let mut other = databases.connect(&server, 2);
    assert_eq!(told(&mut other, "SET k v"), "+OK\r\n");
    let mut heard = Vec::new();
    assert!(
        client.heard(&mut heard).now_or_never().is_none(),
        "{heard:?}"
    );
    said(&mut client, &[("SELECT 2", "+OK\r\n"), ("GET k", "_\r\n")]);
    said(
        &mut other,
        &[("SELECT 2", "+OK\r\n"), ("SET k v", "+OK\r\n")],
    );
    assert_eq!(client.heard(&mut heard).now_or_never(), Some(After::Open));
}

//= docs/redis.md#say-who-may-connect
//# Take a line out, and the connections that gave its password close at
//# their next command.
#[test]
fn who_is_taken_off_the_list_is_left() {
    let (databases, server) = (two(), Server::default());
    let known = known(&["shop default write sesame", "both default write poppy"]);
    let guests = Guests::Known(known.clone());
    let standing = || Standing::of(&guests, None);
    let [mut shop, mut listener, mut both] =
        [1, 2, 3].map(|id| databases.connect(&server, id).standing(standing()));
    for client in [&mut shop, &mut listener] {
        assert_eq!(told(client, "AUTH sesame"), "+OK\r\n");
    }
    assert_eq!(told(&mut both, "AUTH poppy"), "+OK\r\n");
    let _subscribed = told(&mut listener, "SUBSCRIBE news");
    assert_eq!(told(&mut both, "PUBLISH news one"), ":1\r\n");
    let mut heard = Vec::new();
    assert_eq!(listener.heard(&mut heard).now_or_never(), Some(After::Open));
    heard.clear();

    known.renew(passwords(&[
        "both default read poppy",
        "new default read iris",
    ]));
    let get = || crate::read(Request::new(words(b"GET k").unwrap()));
    let ran = shop.run_all(vec![get(), get()]).now_or_never().unwrap();
    let [(reply, After::Close)] = ran.as_slice() else {
        panic!("{ran:?}");
    };
    assert_eq!(shown(&shop, reply), UNKNOWN);
    server.hear(b"news", b"two");
    assert_eq!(
        listener.heard(&mut heard).now_or_never(),
        Some(After::Close)
    );
    assert!(heard.is_empty(), "it heard that no more");
    // What a line says now holds at once.
    said(
        &mut both,
        &[
            ("GET k", "$-1\r\n"),
            ("SET k v", READER),
            ("AUTH iris", "+OK\r\n"),
        ],
    );
}

#[test]
fn what_one_listened_on_another_user_does_not_hear() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&[
        "shop default write sesame",
        "shop default write poppy",
        "notes notes write iris",
    ]));
    let mut client = databases
        .connect(&server, 1)
        .standing(Standing::of(&guests, None));
    let _hello = told(&mut client, "HELLO 3 AUTH shop sesame");
    let _subscribed = told(&mut client, "SUBSCRIBE news");
    for (line, listeners) in [("AUTH sesame", ":1\r\n"), ("AUTH iris", ":0\r\n")] {
        assert_eq!(told(&mut client, line), "+OK\r\n");
        let mut other = databases.connect(&server, 2);
        assert_eq!(told(&mut other, "PUBLISH news hi"), listeners, "{line}");
    }
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [seed; 32])
}

fn who(seed: u8) -> Principal {
    Principal::of(&key(seed).verifying_key())
}

/// A pass of whom `seed` gives the key, to `space`, for a minute from `now`
/// on, in milliseconds.
fn pass(seed: u8, space: &str, now: u64) -> String {
    let key = key(seed);
    let chain = Chain::direct(key.verifying_key());
    let expiry = Deadline::from_millis(now).after(Duration::from_secs(60));
    let pass = Pass::sign((chain, &key), space, expiry);
    pass.and_then(|pass| pass.text()).unwrap()
}

//= docs/redis.md#say-who-may-connect
//# A pass opens the one space that it was signed for
#[test]
fn a_pass_lets_a_writer_into_its_space_while_it_is_good() {
    let (databases, server) = (two(), Server::default());
    let guests = Guests::Known(known(&["shop default write sesame"]).and([who(1)].into()));
    let standing = || Standing::of(&guests, None);
    let connect = || databases.connect(&server, 1).standing(standing());
    let (one, other) = (who(1).to_string(), who(2).to_string());
    let good = pass(1, "notes", 0);
    for line in [
        format!("AUTH {good}"),
        format!("AUTH default {good}"),
        format!("AUTH {one} {good}"),
    ] {
        let mut client = connect();
        said(
            &mut client,
            &[
                (&line, "+OK\r\n"),
                ("GET k", CLOSED),
                ("SELECT 2", "+OK\r\n"),
                ("SET k v", "+OK\r\n"),
            ],
        );
    }
    for (line, why) in [
        (format!("AUTH {other} {good}"), "it is of someone else"),
        (
            format!("AUTH {}", pass(2, "notes", 0)),
            "they may not write",
        ),
        (format!("AUTH shop {good}"), "a name is of a password"),
    ] {
        assert_eq!(told(&mut connect(), &line), WRONG, "{why}");
    }
    let elsewhere = format!("AUTH {}", pass(1, "games", 0));
    let refused = told(&mut connect(), &elsewhere);
    assert_eq!(
        refused,
        "-WRONGPASS the pass is not signed for this database\r\n"
    );
    assert_eq!(told(&mut connect(), "AUTH sesame"), "+OK\r\n");

    let mut early = connect();
    assert_eq!(told(&mut early, &format!("AUTH {good}")), "+OK\r\n");
    for memory in [0, 2].map(|number| databases.get(number).unwrap()) {
        memory.wait(60_001);
    }
    let late = told(&mut connect(), &format!("AUTH {good}"));
    assert_eq!(late, "-WRONGPASS the pass has expired\r\n");
    said(
        &mut early,
        &[("SELECT 2", "+OK\r\n"), ("GET k", "$1\r\nv\r\n")],
    );
}
