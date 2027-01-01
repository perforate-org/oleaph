//! `CLIENT TRACKING`: who read a key hears once that it may be another.

use oleaph_doors::{Load, Store};

use super::channel::{heard, said};
use super::{After, Connection, Server, one, words};
use crate::frame::Request;
use crate::keyspace::memory::Memory;
use crate::reply::Reply;

const NEEDS_RESP3: &str = "-ERR CLIENT TRACKING needs RESP3: send HELLO 3 first\r\n";
const CACHES_NOTHING: &str = "-ERR CLIENT CACHING can be called only when the client is in \
                              tracking mode with OPTIN or OPTOUT mode enabled\r\n";

/// Runs `lines`, which must not be refused.
fn does(connection: &mut Connection<'_, Memory>, lines: &[&str]) {
    for line in lines {
        let shown = said(connection, line);
        assert!(!shown.starts_with('-'), "{line}: {shown}");
    }
}

/// The names `connection` hears are stale, in order.
fn stale(connection: &mut Connection<'_, Memory>) -> Vec<String> {
    let Some((text, after)) = heard(connection) else {
        return Vec::new();
    };
    assert_eq!(after, After::Open);
    let pushes = text.split_terminator(">2\r\n$10\r\ninvalidate\r\n*1\r\n$");
    let names = pushes.skip(1).map(|push| {
        let (_, name) = push.split_once("\r\n").unwrap();
        name.trim_end().to_owned()
    });
    names.collect()
}

/// A connection that tracks what it reads, as `mode` says.
fn tracks<'server>(
    (memory, server): (&'server Memory, &'server Server),
    id: u64,
    mode: &str,
) -> Connection<'server, Memory> {
    let mut connection = Connection::new(memory, server, id);
    let on = format!("CLIENT TRACKING ON {mode}");
    does(&mut connection, &["HELLO 3", &on]);
    connection
}

//= docs/redis.md#copies-that-a-client-keeps
//# It hears so once,
//# until it reads the key again.
#[test]
fn whoever_read_a_key_hears_once_that_it_changed() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut one = tracks((&memory, &server), 1, "");
    let mut two = tracks((&memory, &server), 2, "");
    let mut writer = Connection::new(&memory, &server, 3);
    does(&mut writer, &["SET a 1", "SET b 1"]);
    does(&mut one, &["GET a", "GET a", "MGET a none"]);
    does(&mut two, &["GET a", "GET b"]);
    assert_eq!(memory.minded(), 3, "one watch of a key does for all");
    assert_eq!(heard(&mut one), None);
    does(&mut writer, &["SET a 2"]);
    let push = ">2\r\n$10\r\ninvalidate\r\n*1\r\n$1\r\na\r\n";
    assert_eq!(heard(&mut one), Some((push.to_owned(), After::Open)));
    assert_eq!(stale(&mut two), ["a"]);
    does(&mut writer, &["SET a 3"]);
    assert_eq!(heard(&mut one), None, "it reads it again first");
    does(&mut writer, &["SET none 1"]);
    assert_eq!(stale(&mut one), ["none"], "one that was not there");
    does(&mut one, &["GET a"]);
    does(&mut writer, &["DEL a"]);
    assert_eq!(stale(&mut one), ["a"]);
    assert_eq!(stale(&mut two), Vec::<String>::new());
}

#[test]
fn every_read_is_tracked_and_no_write() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    let mut writer = Connection::new(&memory, &server, 2);
    for (made, read, changed) in [
        ("SET k 1", "EXISTS k", "DEL k"),
        ("SET k 1", "TTL k", "EXPIRE k 9"),
        ("SET k 1", "TYPE k", "APPEND k 2"),
        ("HSET k f 1", "HGET k f", "HSET k f 2"),
        ("HSET k f 1", "HGETALL k", "HDEL k f"),
        ("SADD k m", "SMEMBERS k", "SADD k n"),
        ("SADD k m", "SINTER k", "SREM k m"),
        ("ZADD k 1 m", "ZRANGE k 0 -1", "ZADD k 2 m"),
        ("RPUSH k v", "LRANGE k 0 -1", "LPUSH k w"),
        ("RPUSH k v", "LINDEX k 0", "RPOP k"),
        ("SET k 1", "EVAL return(1) 1 k", "SET k 2"),
    ] {
        does(&mut writer, &["DEL k", made]);
        let _reply = one(&mut client, read);
        assert_eq!(heard(&mut client), None, "{read}");
        does(&mut writer, &[changed]);
        assert_eq!(stale(&mut client), ["k"], "{read}");
    }
    does(
        &mut client,
        &["SET w 1", "INCR w", "DEL w", "SADD s m", "PING"],
    );
    assert_eq!(memory.minded(), 0, "nothing was read to keep");
}

//= docs/redis.md#copies-that-a-client-keeps
//# the end of its lifetime
#[test]
fn a_key_that_runs_out_is_told_of() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    does(&mut client, &["SET a 1 PX 50", "GET a"]);
    memory.wait(49);
    assert_eq!(heard(&mut client), None);
    memory.wait(1);
    assert_eq!(stale(&mut client), ["a"]);
}

#[test]
fn what_nobody_minds_is_told_of_at_once() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    does(&mut client, &["GET a"]);
    assert_eq!(stale(&mut client), ["a"]);
    does(&mut client, &["GET a"]);
    assert_eq!(stale(&mut client), ["a"], "each time");
}

#[test]
fn a_row_is_minded_before_any_of_it_runs() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    let lines = ["GET a", "SET a 1", "SMEMBERS s", "SADD s m"];
    let row = lines.map(|line| crate::read(Request::new(words(line.as_bytes()).unwrap())));
    let ran = futures_util::FutureExt::now_or_never(client.run_all(row.into())).unwrap();
    assert_eq!(ran.first().map(|(reply, _)| reply), Some(&Reply::Nil));
    assert_eq!(stale(&mut client), ["a", "s"], "its own writes too");
}

#[test]
fn a_client_chooses_what_is_tracked() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut chosen = tracks((&memory, &server), 1, "OPTIN");
    does(
        &mut chosen,
        &["GET a", "CLIENT CACHING YES", "GET b", "GET c"],
    );
    does(
        &mut chosen,
        &[
            "CLIENT CACHING YES",
            "MULTI",
            "GET d",
            "TTL e",
            "EXEC",
            "GET f",
        ],
    );
    does(&mut chosen, &["CLIENT CACHING YES", "PING", "GET g"]);
    let mut others = tracks((&memory, &server), 2, "OPTOUT");
    does(
        &mut others,
        &["GET a", "CLIENT CACHING NO", "GET b", "GET c"],
    );
    does(
        &mut others,
        &[
            "CLIENT CACHING NO",
            "MULTI",
            "GET d",
            "EXEC",
            "MULTI",
            "GET e",
            "EXEC",
        ],
    );
    let mut writer = Connection::new(&memory, &server, 3);
    for name in ["a", "b", "c", "d", "e", "f", "g"] {
        does(&mut writer, &[&format!("SET {name} 1")]);
    }
    assert_eq!(stale(&mut chosen), ["b", "d", "e"]);
    assert_eq!(stale(&mut others), ["a", "c", "e"]);
}

#[test]
fn who_tracks_no_more_hears_nothing() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut writer = Connection::new(&memory, &server, 9);
    for ends in ["CLIENT TRACKING OFF", "HELLO 2", "RESET"] {
        let mut client = tracks((&memory, &server), 1, "");
        let mut stays = tracks((&memory, &server), 2, "");
        does(&mut client, &["GET a", "GET b"]);
        does(&mut stays, &["GET a"]);
        does(&mut client, &[ends]);
        assert_eq!(memory.minded(), 1, "{ends}: only what another keeps");
        does(&mut client, &["GET a"]);
        does(&mut writer, &["SET a 1"]);
        assert_eq!(heard(&mut client), None, "{ends}");
        assert_eq!(stale(&mut stays), ["a"], "{ends}");
        does(&mut stays, &["GET a"]);
        drop(stays);
        assert_eq!(memory.minded(), 0, "a connection that closes keeps none");
    }
}

#[test]
fn a_client_can_listen_and_track() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    let mut writer = Connection::new(&memory, &server, 2);
    let _subscribed = one(&mut client, "SUBSCRIBE news");
    does(&mut client, &["GET a"]);
    let _unsubscribed = one(&mut client, "UNSUBSCRIBE news");
    does(&mut writer, &["SET a 1"]);
    assert_eq!(stale(&mut client), ["a"]);
}

#[test]
fn tracking_says_what_it_does() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = Connection::new(&memory, &server, 1);
    let info = |redirect: &str, flags: &[&str]| {
        let flags = flags
            .iter()
            .map(|flag| format!("${}\r\n{flag}\r\n", flag.len()));
        let flags: Vec<_> = flags.collect();
        format!(
            "%3\r\n$5\r\nflags\r\n*{}\r\n{}$8\r\nredirect\r\n:{redirect}\r\n$8\r\nprefixes\r\n*0\r\n",
            flags.len(),
            flags.concat()
        )
    };
    let (off, every) = (info("-1", &["off"]), info("0", &["on"]));
    let chosen = info("0", &["on", "optin"]);
    let asked = info("0", &["on", "optin", "caching-yes"]);
    let others = info("0", &["on", "optout"]);
    let unasked = info("0", &["on", "optout", "caching-no"]);
    let other_mode = "-ERR You can't switch OPTIN/OPTOUT mode before disabling tracking for this \
                      client, and then re-enabling it with a different mode.\r\n";
    let plainly = "-ERR CLIENT TRACKING takes no BCAST, PREFIX, NOLOOP or REDIRECT here\r\n";
    let syntax = "-ERR syntax error\r\n";
    let both = "-ERR OPTIN and OPTOUT options at the same time are not compatible\r\n";
    for (line, expected) in [
        ("CLIENT TRACKING ON", NEEDS_RESP3),
        ("CLIENT TRACKING OFF", "+OK\r\n"),
        ("CLIENT GETREDIR", ":-1\r\n"),
    ] {
        assert_eq!(said(&mut client, line), expected, "{line}");
    }
    does(&mut client, &["HELLO 3"]);
    for (line, expected) in [
        ("CLIENT TRACKINGINFO", off.as_str()),
        ("CLIENT CACHING YES", CACHES_NOTHING),
        ("CLIENT TRACKING ON", "+OK\r\n"),
        ("CLIENT TRACKING ON", "+OK\r\n"),
        ("CLIENT TRACKINGINFO", &every),
        ("CLIENT GETREDIR", ":0\r\n"),
        ("CLIENT CACHING NO", CACHES_NOTHING),
        ("CLIENT TRACKING ON OPTIN", other_mode),
        ("CLIENT TRACKING OFF", "+OK\r\n"),
        ("CLIENT TRACKING ON OPTIN", "+OK\r\n"),
        ("CLIENT TRACKINGINFO", &chosen),
        ("CLIENT CACHING YES", "+OK\r\n"),
        ("CLIENT TRACKINGINFO", &asked),
        ("PING", "+PONG\r\n"),
        ("CLIENT TRACKINGINFO", &chosen),
        (
            "CLIENT CACHING NO",
            "-ERR CLIENT CACHING NO is only valid when tracking is enabled in OPTOUT mode.\r\n",
        ),
        ("CLIENT TRACKING OFF", "+OK\r\n"),
        ("CLIENT TRACKING ON optout", "+OK\r\n"),
        ("CLIENT TRACKINGINFO", &others),
        ("CLIENT CACHING NO", "+OK\r\n"),
        ("CLIENT TRACKINGINFO", &unasked),
        (
            "CLIENT CACHING YES",
            "-ERR CLIENT CACHING YES is only valid when tracking is enabled in OPTIN mode.\r\n",
        ),
        ("CLIENT TRACKING OFF", "+OK\r\n"),
        ("CLIENT TRACKING ON BCAST", plainly),
        ("CLIENT TRACKING ON REDIRECT 4", plainly),
        ("CLIENT TRACKING ON NOLOOP", plainly),
        ("CLIENT TRACKING ON PREFIX a", plainly),
        ("CLIENT TRACKING ON WHAT", syntax),
        ("CLIENT TRACKING MAYBE", syntax),
        ("CLIENT CACHING MAYBE", syntax),
        ("CLIENT TRACKING ON OPTIN OPTOUT", both),
        ("CLIENT TRACKINGINFO", &off),
    ] {
        assert_eq!(said(&mut client, line), expected, "{line}");
    }
}

#[test]
fn a_client_without_room_for_what_it_reads_hears_at_once_that_it_may_be_another() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    // One client may have half of it.
    let store = Store::of(64 << 10);
    let load = Load::within(&store, None);
    let mut client = tracks((&memory, &server), 1, "").counted_by(&load);
    let names: Vec<_> = (0..300).map(|name| format!("GET key-{name}")).collect();
    let lines: Vec<_> = names.iter().map(String::as_str).collect();
    does(&mut client, &lines);
    let told = stale(&mut client);
    assert_eq!(
        memory.minded() + told.len(),
        300,
        "each is minded, or not kept"
    );
    assert!((100..250).contains(&told.len()), "{}", told.len());
}

#[test]
fn a_client_keeps_nothing_of_a_key_that_it_was_told_of() {
    let (memory, server) = (Memory::telling_changes(), Server::default());
    let mut client = tracks((&memory, &server), 1, "");
    let mut writer = Connection::new(&memory, &server, 2);
    assert_eq!(server.tracking.weight(1), 0);
    does(&mut client, &["GET a", "GET long"]);
    let both = server.tracking.weight(1);
    does(&mut writer, &["SET long 1"]);
    let one = server.tracking.weight(1);
    assert!(0 < one && one < both, "{one} of {both}");
    does(&mut writer, &["SET a 1"]);
    assert_eq!(server.tracking.weight(1), 0);
}
