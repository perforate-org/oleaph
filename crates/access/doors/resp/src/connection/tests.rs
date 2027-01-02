use std::collections::BTreeMap;
use std::fmt::Write as _;

use futures_util::FutureExt as _;
use proptest::prelude::*;

use oleaph_storage::{WriteBatch, integer};

use super::run::{MOST_PAGES, MOST_ROW};
use super::{After, Asked, Connection, ENOUGH, MOST_HEARD, Relay, Server};
use crate::frame::{Request, words};
use crate::keyspace::Keyspace as _;
use crate::keyspace::memory::Memory;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

/// Runs `line` on `connection`, as it came alone: its reply.
fn one(connection: &mut Connection<'_, Memory>, line: &str) -> Reply {
    let command = crate::read(Request::new(words(line.as_bytes()).unwrap()));
    let mut replies = connection.run_all(vec![command]).now_or_never().unwrap();
    assert_eq!(replies.len(), 1, "{line}");
    replies.pop().unwrap().0
}

/// Runs each line on one connection, and shows each reply as RESP.
fn session(memory: &Memory, lines: &[&str]) -> Vec<String> {
    let server = Server::default();
    let mut connection = Connection::new(memory, &server, 7);
    lines
        .iter()
        .map(|line| {
            let reply = one(&mut connection, line);
            let mut out = Vec::new();
            reply.encode(connection.protocol(), &mut out);
            String::from_utf8(out).unwrap()
        })
        .collect()
}

fn check(lines: &[(&str, &str)]) {
    let memory = Memory::default();
    let asked: Vec<&str> = lines.iter().map(|(line, _)| *line).collect();
    let answered = session(&memory, &asked);
    for ((line, expected), answer) in lines.iter().zip(answered) {
        assert_eq!(answer, *expected, "{line}");
    }
}

mod channel;
mod cluster;
mod hash;
mod list;
mod select;
mod sorted;
mod standing;
mod tracking;
mod unsorted;

#[test]
fn strings_are_set_and_read() {
    check(&[
        ("GET k", "$-1\r\n"),
        ("SET k v", "+OK\r\n"),
        ("GET k", "$1\r\nv\r\n"),
        ("SET k w NX", "$-1\r\n"),
        ("SET k w XX GET", "$1\r\nv\r\n"),
        ("SET n 1 XX", "$-1\r\n"),
        ("SET n 1 NX", "+OK\r\n"),
        ("SETNX n 2", ":0\r\n"),
        ("SETNX m 2", ":1\r\n"),
        ("GETSET m 3", "$1\r\n2\r\n"),
        ("STRLEN k", ":1\r\n"),
        ("STRLEN none", ":0\r\n"),
        ("APPEND k xy", ":3\r\n"),
        ("GET k", "$3\r\nwxy\r\n"),
        ("TYPE k", "+string\r\n"),
        ("TYPE none", "+none\r\n"),
        ("GETDEL k", "$3\r\nwxy\r\n"),
        ("GETDEL k", "$-1\r\n"),
    ]);
}

/// Like [`check`], but a line `WAIT n` moves the clock on by `n`
/// milliseconds instead of running a command.
fn check_timed(lines: &[(&str, &str)]) {
    let memory = Memory::default();
    for (line, expected) in lines {
        if let Some(millis) = line.strip_prefix("WAIT ") {
            memory.wait(millis.parse().unwrap());
        } else {
            let answered = session(&memory, &[line]);
            assert_eq!(answered, [*expected], "{line}");
        }
    }
}

#[test]
fn values_expire() {
    check_timed(&[
        ("SET k v EX 10", "+OK\r\n"),
        ("TTL k", ":10\r\n"),
        ("PTTL k", ":10000\r\n"),
        ("EXPIRETIME k", ":10\r\n"),
        ("PEXPIRETIME k", ":10000\r\n"),
        ("WAIT 2500", ""),
        ("TTL k", ":8\r\n"),
        ("PTTL k", ":7500\r\n"),
        ("WAIT 7499", ""),
        ("GET k", "$1\r\nv\r\n"),
        ("WAIT 1", ""),
        ("GET k", "$-1\r\n"),
        ("EXISTS k", ":0\r\n"),
        ("TTL k", ":-2\r\n"),
        ("PEXPIRETIME k", ":-2\r\n"),
        ("SET k v NX", "+OK\r\n"),
        ("TTL k", ":-1\r\n"),
        ("EXPIRETIME k", ":-1\r\n"),
    ]);
}

#[test]
fn writes_keep_or_clear_lifetimes() {
    check_timed(&[
        ("SET k v EX 5", "+OK\r\n"),
        ("SET k w KEEPTTL", "+OK\r\n"),
        ("TTL k", ":5\r\n"),
        ("APPEND k x", ":2\r\n"),
        ("TTL k", ":5\r\n"),
        ("SET k v", "+OK\r\n"),
        ("TTL k", ":-1\r\n"),
        ("SETEX n 3 1", "+OK\r\n"),
        ("INCR n", ":2\r\n"),
        ("TTL n", ":3\r\n"),
        ("PSETEX m 1500 x", "+OK\r\n"),
        ("PTTL m", ":1500\r\n"),
        ("SET q v PXAT 4000 GET", "$-1\r\n"),
        ("PEXPIRETIME q", ":4000\r\n"),
        ("WAIT 3000", ""),
        ("MGET n m q", "*3\r\n$-1\r\n$-1\r\n$1\r\nv\r\n"),
        ("INCR n", ":1\r\n"),
        ("TTL n", ":-1\r\n"),
        (
            "SET k v EX 0",
            "-ERR invalid expire time in 'set' command\r\n",
        ),
        (
            "SETEX k -1 v",
            "-ERR invalid expire time in 'setex' command\r\n",
        ),
    ]);
}

#[test]
fn expire_follows_its_flags() {
    check_timed(&[
        ("EXPIRE none 5", ":0\r\n"),
        ("SET k v", "+OK\r\n"),
        ("EXPIRE k 5 XX", ":0\r\n"),
        ("EXPIRE k 5 GT", ":0\r\n"),
        ("EXPIRE k 5 NX", ":1\r\n"),
        ("EXPIRE k 9 NX", ":0\r\n"),
        ("EXPIRE k 3 GT", ":0\r\n"),
        ("EXPIRE k 9 GT", ":1\r\n"),
        ("EXPIRE k 20 LT", ":0\r\n"),
        ("PEXPIRE k 4000 LT XX", ":1\r\n"),
        ("PTTL k", ":4000\r\n"),
        ("EXPIREAT k 100", ":1\r\n"),
        ("EXPIRETIME k", ":100\r\n"),
        ("PERSIST k", ":1\r\n"),
        ("PERSIST k", ":0\r\n"),
        ("TTL k", ":-1\r\n"),
        ("EXPIRE k 1 LT", ":1\r\n"),
        ("EXPIRE k 0", ":1\r\n"),
        ("GET k", "$-1\r\n"),
        ("SET k v", "+OK\r\n"),
        ("PEXPIREAT k 0", ":1\r\n"),
        ("EXISTS k", ":0\r\n"),
        (
            "EXPIRE k 1 NX GT",
            "-ERR NX and XX, GT or LT options at the same time are not compatible\r\n",
        ),
        (
            "EXPIRE k 1 GT LT",
            "-ERR GT and LT options at the same time are not compatible\r\n",
        ),
    ]);
}

#[test]
fn getex_reads_and_renews() {
    check_timed(&[
        ("GETEX none EX 5", "$-1\r\n"),
        ("TTL none", ":-2\r\n"),
        ("SET k v", "+OK\r\n"),
        ("GETEX k", "$1\r\nv\r\n"),
        ("TTL k", ":-1\r\n"),
        ("GETEX k EX 100", "$1\r\nv\r\n"),
        ("TTL k", ":100\r\n"),
        ("GETEX k PX 50", "$1\r\nv\r\n"),
        ("PTTL k", ":50\r\n"),
        ("GETEX k PERSIST", "$1\r\nv\r\n"),
        ("TTL k", ":-1\r\n"),
        ("GETEX k EXAT 1", "$1\r\nv\r\n"),
        ("PTTL k", ":1000\r\n"),
        ("WAIT 1000", ""),
        ("GETEX k", "$-1\r\n"),
    ]);
}

#[test]
fn many_keys_at_once() {
    check(&[
        ("MSET a 1 b 2", "+OK\r\n"),
        ("MGET a x b", "*3\r\n$1\r\n1\r\n$-1\r\n$1\r\n2\r\n"),
        ("EXISTS a a x b", ":3\r\n"),
        ("DEL a a x", ":1\r\n"),
        ("UNLINK b", ":1\r\n"),
        ("EXISTS a b", ":0\r\n"),
    ]);
}

#[test]
fn numbers_add_up() {
    check(&[
        ("INCR c", ":1\r\n"),
        ("INCRBY c 10", ":11\r\n"),
        ("DECR c", ":10\r\n"),
        ("DECRBY c 20", ":-10\r\n"),
        ("SET c 9223372036854775807", "+OK\r\n"),
        ("INCR c", "-ERR increment or decrement would overflow\r\n"),
        ("GET c", "$19\r\n9223372036854775807\r\n"),
        ("SET s x", "+OK\r\n"),
        ("INCR s", "-ERR value is not an integer or out of range\r\n"),
    ]);
}

//= docs/redis.md#what-differs-from-redis
//# A `DEL` over several shards removes each key on its own.
#[test]
fn del_removes_keys_on_several_shards_one_by_one() {
    let memory = Memory::split(b"d");
    let replies = session(
        &memory,
        &["MSET a 1 b 2 z 3", "DEL a b", "DEL a z q", "EXISTS a b z"],
    );
    assert_eq!(
        replies,
        ["+OK\r\n", ":2\r\n", ":1\r\n", ":0\r\n"],
        "removed"
    );
}

#[test]
fn keys_reads_a_bounded_number_of_pages() {
    // The memory keyspace pages two keys at a time.
    let most = MOST_PAGES.saturating_mul(2);
    let pairs = (0..most).fold(String::new(), |mut pairs, key| {
        let _infallible = write!(pairs, " {key:05} v");
        pairs
    });
    let memory = Memory::default();
    let replies = session(&memory, &[&format!("MSET{pairs}"), "KEYS *"]);
    assert!(replies[1].starts_with(&format!("*{most}\r\n")), "every key");
    let more = session(&memory, &["SET 99999 v", "KEYS *"]);
    let refused = format!("-{}\r\n", Refusal::TooManyKeys(MOST_PAGES));
    assert_eq!(more[1], refused, "one more page");
}

#[test]
fn scans_go_on_from_their_cursor() {
    let memory = Memory::default();
    let replies = session(
        &memory,
        &[
            "MSET a 1 b 2 c 3 d 4",
            "SCAN 0",
            "SCAN 1",
            "SCAN 0 MATCH [bd]",
            "SCAN 0 TYPE hash",
            "SCAN 99",
            "KEYS *",
            "KEYS ?",
        ],
    );
    // Keys come in the order of their slots: b, c, d, then a.
    assert_eq!(
        replies[1], "*2\r\n$1\r\n1\r\n*2\r\n$1\r\nb\r\n$1\r\nc\r\n",
        "first page"
    );
    assert_eq!(
        replies[2], "*2\r\n$1\r\n0\r\n*2\r\n$1\r\nd\r\n$1\r\na\r\n",
        "last page"
    );
    assert_eq!(replies[3], "*2\r\n$1\r\n2\r\n*1\r\n$1\r\nb\r\n", "matched");
    assert_eq!(replies[4], "*2\r\n$1\r\n3\r\n*0\r\n", "no hashes");
    assert_eq!(replies[5], "-ERR invalid cursor\r\n", "unknown cursor");
    let all = "*4\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\nd\r\n$1\r\na\r\n";
    assert_eq!(replies[6], all, "every key");
    assert_eq!(replies[7], all, "every key of one byte");
}

//= docs/redis.md#what-differs-from-redis
//# `SCAN` and `KEYS` show only keys that were written through Redis.
#[test]
fn keys_written_other_ways_are_no_redis_keys() {
    let memory = Memory::default();
    let raw = WriteBatch::new()
        .put(b"a".to_vec(), b"raw".to_vec())
        .put(oleaph_storage::group::key(b"a", b"x"), b"part".to_vec());
    memory.write(raw).now_or_never().unwrap().unwrap();
    let asked = ["GET a", "SET b 1", "KEYS *", "SCAN 0", "SCAN 1"];
    let replies = session(&memory, &asked);
    assert_eq!(replies[0], "$-1\r\n", "not the raw key");
    assert_eq!(replies[2], "*1\r\n$1\r\nb\r\n", "only b");
    let scanned = "*2\r\n$1\r\n1\r\n*1\r\n$1\r\nb\r\n";
    assert_eq!(replies[3], scanned, "only b");
    assert_eq!(replies[4], "*2\r\n$1\r\n0\r\n*0\r\n", "and no other");
}

#[test]
fn hello_changes_the_version() {
    let memory = Memory::default();
    let replies = session(
        &memory,
        &[
            "GET k",
            "HELLO 3 SETNAME me",
            "GET k",
            "CLIENT GETNAME",
            "RESET",
            "GET k",
            "CLIENT GETNAME",
        ],
    );
    assert_eq!(replies[0], "$-1\r\n", "RESP2 nil");
    assert!(
        replies[1].starts_with("%7\r\n$6\r\nserver\r\n$6\r\noleaph\r\n"),
        "{}",
        replies[1]
    );
    assert!(
        replies[1].contains("$5\r\nproto\r\n:3\r\n"),
        "{}",
        replies[1]
    );
    assert_eq!(replies[2], "_\r\n", "RESP3 null");
    assert_eq!(replies[3], "$2\r\nme\r\n", "named");
    assert_eq!(replies[4], "+RESET\r\n", "reset");
    assert_eq!(replies[5], "$-1\r\n", "RESP2 again");
    assert_eq!(replies[6], "$-1\r\n", "unnamed");
}

#[test]
fn the_connection_and_server_commands_answer() {
    check(&[
        ("PING", "+PONG\r\n"),
        ("PING hi", "$2\r\nhi\r\n"),
        ("ECHO hi", "$2\r\nhi\r\n"),
        ("SELECT 0", "+OK\r\n"),
        ("SELECT 1", "-ERR DB index is out of range\r\n"),
        ("CLIENT ID", ":7\r\n"),
        ("CLIENT SETINFO LIB-NAME x", "+OK\r\n"),
        ("CLIENT SETNAME n", "+OK\r\n"),
        ("CLIENT GETNAME", "$1\r\nn\r\n"),
        ("COMMAND", "*0\r\n"),
        ("COMMAND COUNT", ":0\r\n"),
        ("COMMAND DOCS", "*0\r\n"),
        ("CONFIG GET save", "*0\r\n"),
        (
            "AUTH secret",
            "-ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?\r\n",
        ),
        (
            "FROB",
            "-ERR unknown command 'FROB', with args beginning with: \r\n",
        ),
        (
            "GET",
            "-ERR wrong number of arguments for 'get' command\r\n",
        ),
    ]);
    let memory = Memory::default();
    let info = session(&memory, &["INFO"]);
    assert!(info[0].contains("redis_version:"), "{}", info[0]);
}

#[test]
fn time_is_the_keyspace_s_clock_in_seconds_and_microseconds() {
    let memory = Memory::default();
    memory.wait(1_234_567);
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 1);
    assert_eq!(
        one(&mut connection, "TIME"),
        Reply::Array(vec![
            Reply::Bulk(b"1234".to_vec()),
            Reply::Bulk(b"567000".to_vec()),
        ]),
        "seconds, then the microseconds past them"
    );
}

/// Runs `lines` on one connection as one row, as a client sends them
/// without waiting for replies: each reply as RESP.
fn row(memory: &Memory, lines: &[&str]) -> Vec<String> {
    let server = Server::default();
    let mut connection = Connection::new(memory, &server, 7);
    let commands = lines
        .iter()
        .map(|line| crate::read(Request::new(words(line.as_bytes()).unwrap())))
        .collect();
    let replies = connection.run_all(commands).now_or_never().unwrap();
    replies
        .into_iter()
        .map(|(reply, _)| {
            let mut out = Vec::new();
            reply.encode(connection.protocol(), &mut out);
            String::from_utf8(out).unwrap()
        })
        .collect()
}

/// Runs `lines` as one row on `memory`, and checks each reply: how many
/// rounds it took.
fn check_row(memory: &Memory, lines: &[(&str, &str)]) -> usize {
    let before = memory.rounds();
    let asked: Vec<&str> = lines.iter().map(|(line, _)| *line).collect();
    let answered = row(memory, &asked);
    assert_eq!(answered.len(), lines.len(), "a reply each: {answered:?}");
    for ((line, expected), answer) in lines.iter().zip(answered) {
        assert_eq!(answer, *expected, "{line}");
    }
    memory.rounds().saturating_sub(before)
}

#[test]
fn a_row_runs_as_one_script_in_order() {
    let memory = Memory::default();
    let rounds = check_row(
        &memory,
        &[
            ("SET k 1", "+OK\r\n"),
            ("INCR k", ":2\r\n"),
            ("GET k", "$1\r\n2\r\n"),
            ("APPEND k 0", ":2\r\n"),
            ("MGET k z", "*2\r\n$2\r\n20\r\n$-1\r\n"),
            ("EXISTS k z k", ":2\r\n"),
            ("STRLEN k", ":2\r\n"),
            ("TYPE z", "+none\r\n"),
            ("SETNX z 1", ":1\r\n"),
            ("SET z 2 XX GET", "$1\r\n1\r\n"),
            ("SET y 2 XX", "$-1\r\n"),
            ("GETDEL z", "$1\r\n2\r\n"),
            ("MSET a 1 b 2", "+OK\r\n"),
            ("DEL a b c", ":2\r\n"),
            ("EXPIRE k 10", ":1\r\n"),
            ("TTL k", ":10\r\n"),
            ("GETEX k PERSIST", "$2\r\n20\r\n"),
            ("PTTL k", ":-1\r\n"),
        ],
    );
    assert_eq!(rounds, 1, "one script");
}

#[test]
fn a_row_that_only_reads_reads_once() {
    let memory = Memory::default();
    let _set = check_row(&memory, &[("SET k v", "+OK\r\n")]);
    let rounds = check_row(
        &memory,
        &[
            ("GET k", "$1\r\nv\r\n"),
            ("MGET z k", "*2\r\n$-1\r\n$1\r\nv\r\n"),
            ("EXISTS k", ":1\r\n"),
            ("STRLEN k", ":1\r\n"),
            ("TYPE k", "+string\r\n"),
            ("GETEX k", "$1\r\nv\r\n"),
        ],
    );
    assert_eq!(rounds, 1, "one read");
}

#[test]
fn a_row_with_a_failing_command_runs_each_on_its_own() {
    let memory = Memory::default();
    let rounds = check_row(
        &memory,
        &[
            ("SET s text", "+OK\r\n"),
            ("INCR s", "-ERR value is not an integer or out of range\r\n"),
            ("INCR n", ":1\r\n"),
        ],
    );
    assert_eq!(rounds, 4, "the row, then each");
    assert_eq!(
        memory.keys().get(b"n".as_slice()),
        Some(&b"1".to_vec()),
        "applied"
    );
}

#[test]
fn a_row_across_shards_runs_each_on_its_own() {
    let memory = Memory::split(b"d");
    let rounds = check_row(
        &memory,
        &[
            ("SET a 1", "+OK\r\n"),
            ("SET z 2", "+OK\r\n"),
            ("MSET b 1 y 2", "+OK\r\n"),
            ("DEL a z x", ":2\r\n"),
        ],
    );
    // The row; then each: one, one, a write, a script and a removal of each key.
    assert_eq!(rounds, 1 + 1 + 1 + 1 + 4, "rounds");
    assert_eq!(memory.keys().len(), 2, "b and y: {:?}", memory.keys());
}

#[test]
fn a_set_that_answers_ok_is_a_write_not_a_script() {
    let memory = Memory::default();
    let plain = check_row(
        &memory,
        &[("SET a 1", "+OK\r\n"), ("MSET b 2 c 3", "+OK\r\n")],
    );
    assert_eq!((plain, memory.scripts()), (1, 0), "one write");
    let reading = check_row(
        &memory,
        &[("SET a 4 KEEPTTL", "+OK\r\n"), ("SET d 5 NX", "+OK\r\n")],
    );
    assert_eq!((reading, memory.scripts()), (1, 1), "these read first");
    let gets = [
        ("GET a", "$1\r\n4\r\n"),
        ("MGET b x", "*2\r\n$1\r\n2\r\n$-1\r\n"),
    ];
    for some in [&gets[..], &gets[..1]] {
        let _rounds = check_row(&memory, some);
        assert_eq!(memory.scripts(), 1, "a read is no script");
    }
    assert_eq!(memory.keys().len(), 4, "a to d: {:?}", memory.keys());
}

#[test]
fn replies_are_given_back_as_soon_as_they_are_enough() {
    let memory = Memory::default();
    let server = Server::default();
    for (short, together) in [(0, 1), (1, 2)] {
        let value = "x".repeat(ENOUGH - size_of::<Reply>() - short);
        let mut connection = Connection::new(&memory, &server, 7);
        let _set = one(&mut connection, &format!("SET k {value}"));
        let lines = ["GET k", "PING"];
        let read = |line: &str| crate::read(Request::new(words(line.as_bytes()).unwrap()));
        let mut asked = Asked::new(lines.map(read).into());
        let answered = connection.answer(&mut asked).now_or_never().unwrap();
        let first = answered.first().map(|one| one.reply().weight());
        assert_eq!(first, Some(ENOUGH - short));
        assert_eq!(answered.len(), together, "{short} fewer than enough");
    }
}

#[test]
fn a_row_of_sets_across_shards_is_a_write_on_each() {
    let memory = Memory::split(b"d");
    let rounds = check_row(&memory, &[("SET a 1", "+OK\r\n"), ("SET z 2", "+OK\r\n")]);
    assert_eq!(rounds, 2, "a write on each shard, not one across them");
    assert_eq!(memory.keys().len(), 2, "a and z: {:?}", memory.keys());
}

#[test]
fn a_row_across_shards_runs_together_on_each_and_answers_in_order() {
    let memory = Memory::split(b"d");
    let rounds = check_row(
        &memory,
        &[
            ("SET a 1", "+OK\r\n"),
            ("INCR z", ":1\r\n"),
            ("INCR a", ":2\r\n"),
            ("SET y 5", "+OK\r\n"),
            ("INCR z", ":2\r\n"),
            ("GET a", "$1\r\n2\r\n"),
            ("INCR b", ":1\r\n"),
            ("GET y", "$1\r\n5\r\n"),
        ],
    );
    assert_eq!(rounds, 2, "one script on each shard");
    assert_eq!(memory.keys().len(), 4, "a, b, y and z: {:?}", memory.keys());
}

#[test]
fn a_row_stops_at_what_cannot_run_together() {
    let memory = Memory::default();
    let rounds = check_row(
        &memory,
        &[
            ("SET k 1", "+OK\r\n"),
            ("INCR k", ":2\r\n"),
            ("PING", "+PONG\r\n"),
            (
                "GET",
                "-ERR wrong number of arguments for 'get' command\r\n",
            ),
            ("INCR k", ":3\r\n"),
            ("GET k", "$1\r\n3\r\n"),
            ("QUIT", "+OK\r\n"),
        ],
    );
    assert_eq!(rounds, 2, "before PING, and after the refusal");
    let after_quit = row(&memory, &["QUIT", "GET k"]);
    assert_eq!(after_quit, ["+OK\r\n"], "nothing after QUIT");
}

#[test]
fn a_long_row_runs_in_parts() {
    // Each SET writes its string and removes a hash, a sorted set and a
    // set of the name: one operation for each kind.
    let fit = MOST_ROW.div_euclid(crate::part::KINDS);
    for (count, rounds) in [(fit, 1), (fit + 1, 2)] {
        let memory = Memory::default();
        let lines: Vec<String> = (0..count).map(|at| format!("SET k{at} v")).collect();
        let asked: Vec<&str> = lines.iter().map(String::as_str).collect();
        let replies = row(&memory, &asked);
        assert!(
            replies.iter().all(|reply| reply == "+OK\r\n"),
            "{replies:?}"
        );
        assert_eq!(memory.rounds(), rounds, "{count} commands");
    }
}

#[test]
fn quit_closes_once_answered() {
    let memory = Memory::default();
    let server = Server::default();
    let mut connection = Connection::new(&memory, &server, 1);
    let command = crate::read(Request::new(vec![b"QUIT".to_vec()])).unwrap();
    let (reply, after) = connection.run(command).now_or_never().unwrap();
    assert_eq!((reply, after), (Reply::OK, After::Close), "closes");
    assert_eq!(connection.protocol(), Protocol::Resp2, "still RESP2");
}

#[test]
fn cursors_are_forgotten_oldest_first() {
    let server = Server::default();
    let first = server.cursors.keep(b"a".to_vec());
    for _ in 0..super::MOST_CURSORS {
        let _cursor = server.cursors.keep(b"b".to_vec());
    }
    assert_eq!(server.cursors.start(first), None, "forgotten");
    assert_eq!(server.cursors.start(first + 1), Some(b"b".to_vec()), "kept");
    assert_eq!(server.cursors.start(0), Some(Vec::new()), "zero starts");
}

/// A model of the strings: what each command does to a map.
fn model(held: &mut BTreeMap<Vec<u8>, Vec<u8>>, op: &Op) -> Reply {
    match op {
        Op::Set(key, value) => {
            let _old = held.insert(key.clone(), value.clone());
            Reply::OK
        }
        Op::Get(key) => Reply::value(held.get(key).cloned()),
        Op::Del(key) => Reply::count(usize::from(held.remove(key).is_some())),
        Op::Incr(key) => {
            let old = held.get(key).map_or(Some(0), |old| integer(old));
            match old.map(|old| old.checked_add(1)) {
                Some(Some(new)) => {
                    let _old = held.insert(key.clone(), new.to_string().into_bytes());
                    Reply::Integer(new)
                }
                Some(None) => Refusal::Overflow.into(),
                None => Refusal::NotInteger.into(),
            }
        }
        Op::Append(key, value) => {
            let joined = [held.get(key).cloned().unwrap_or_default(), value.clone()].concat();
            let length = joined.len();
            let _old = held.insert(key.clone(), joined);
            Reply::count(length)
        }
    }
}

#[derive(Debug, Clone)]
enum Op {
    Set(Vec<u8>, Vec<u8>),
    Get(Vec<u8>),
    Del(Vec<u8>),
    Incr(Vec<u8>),
    Append(Vec<u8>, Vec<u8>),
}

impl Op {
    fn request(&self) -> Request {
        let words: Vec<&[u8]> = match self {
            Self::Set(key, value) => vec![b"SET", key, value],
            Self::Get(key) => vec![b"GET", key],
            Self::Del(key) => vec![b"DEL", key],
            Self::Incr(key) => vec![b"INCR", key],
            Self::Append(key, value) => vec![b"APPEND", key, value],
        };
        Request::new(words.into_iter().map(<[u8]>::to_vec).collect())
    }
}

fn op() -> impl Strategy<Value = Op> {
    let key = prop_oneof![Just(b"a".to_vec()), Just(b"b".to_vec())];
    let value = prop_oneof![
        Just(b"1".to_vec()),
        Just(b"-2".to_vec()),
        Just(b"x".to_vec()),
        Just(b"9223372036854775807".to_vec()),
    ];
    prop_oneof![
        (key.clone(), value.clone()).prop_map(|(key, value)| Op::Set(key, value)),
        key.clone().prop_map(Op::Get),
        key.clone().prop_map(Op::Del),
        key.clone().prop_map(Op::Incr),
        (key, value).prop_map(|(key, value)| Op::Append(key, value)),
    ]
}

proptest! {
    #[test]
    fn commands_do_what_the_model_does(ops in proptest::collection::vec(op(), 0..24)) {
        let memory = Memory::default();
        let server = Server::default();
        let mut connection = Connection::new(&memory, &server, 1);
        let mut held = BTreeMap::new();
        for op in &ops {
            let command = crate::read(op.request()).unwrap();
            let (reply, _) = connection.run(command).now_or_never().unwrap();
            prop_assert_eq!(reply, model(&mut held, op), "{:?}", op);
        }
        prop_assert_eq!(&memory.keys(), &held);
    }
}

/// Runs each `(client, line)` on the connection of that client, two of
/// them on `memory`, and checks each reply.
fn check_two(memory: &Memory, lines: &[(usize, &str, &str)]) {
    let server = Server::default();
    let mut connections = [
        Connection::new(memory, &server, 1),
        Connection::new(memory, &server, 2),
    ];
    for (client, line, expected) in lines {
        let connection = &mut connections[*client];
        let reply = one(connection, line);
        let mut out = Vec::new();
        reply.encode(connection.protocol(), &mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            *expected,
            "{client}: {line}"
        );
    }
}

#[test]
fn a_transaction_queues_its_commands_and_runs_them_as_one_script() {
    let memory = Memory::default();
    check(&[
        ("SET n 1", "+OK\r\n"),
        ("MULTI", "+OK\r\n"),
        ("INCR n", "+QUEUED\r\n"),
        ("GET n", "+QUEUED\r\n"),
        ("SET k v", "+QUEUED\r\n"),
        ("EXEC", "*3\r\n:2\r\n$1\r\n2\r\n+OK\r\n"),
        ("GET k", "$1\r\nv\r\n"),
        ("MULTI", "+OK\r\n"),
        ("EXEC", "*0\r\n"),
    ]);
    let before = memory.scripts();
    let answered = session(&memory, &["MULTI", "INCR a", "INCR b", "EXEC"]);
    assert_eq!(answered[3], "*2\r\n:1\r\n:1\r\n");
    assert_eq!(memory.scripts() - before, 1, "one script");
}

#[test]
fn a_transaction_is_discarded_or_refused_as_in_redis() {
    check(&[
        ("EXEC", "-ERR EXEC without MULTI\r\n"),
        ("DISCARD", "-ERR DISCARD without MULTI\r\n"),
        ("MULTI", "+OK\r\n"),
        ("MULTI", "-ERR MULTI calls can not be nested\r\n"),
        ("WATCH k", "-ERR WATCH inside MULTI is not allowed\r\n"),
        ("SET k v", "+QUEUED\r\n"),
        ("DISCARD", "+OK\r\n"),
        ("GET k", "$-1\r\n"),
        // A command that cannot be read spoils the transaction.
        ("MULTI", "+OK\r\n"),
        ("SET k v", "+QUEUED\r\n"),
        (
            "SET k",
            "-ERR wrong number of arguments for 'set' command\r\n",
        ),
        (
            "EXEC",
            "-EXECABORT Transaction discarded because of previous errors.\r\n",
        ),
        ("GET k", "$-1\r\n"),
        // So does one that cannot be queued.
        ("MULTI", "+OK\r\n"),
        ("KEYS *", "-ERR this command cannot run inside MULTI\r\n"),
        (
            "EXEC",
            "-EXECABORT Transaction discarded because of previous errors.\r\n",
        ),
    ]);
}

//= docs/redis.md#what-differs-from-redis
//# `EXEC` fails and writes nothing
#[test]
fn a_failing_command_fails_the_whole_transaction() {
    let memory = Memory::default();
    let answered = session(
        &memory,
        &["SET s x", "MULTI", "SET k v", "INCR s", "EXEC", "GET k"],
    );
    assert!(answered[4].starts_with('-'), "{}", answered[4]);
    assert_eq!(answered[5], "$-1\r\n", "nothing written");
}

#[test]
fn a_transaction_runs_only_while_what_it_watched_stands() {
    let memory = Memory::default();
    check_two(
        &memory,
        &[
            (0, "SET gold 10", "+OK\r\n"),
            (0, "WATCH gold", "+OK\r\n"),
            (0, "GET gold", "$2\r\n10\r\n"),
            (1, "SET other 1", "+OK\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "DECRBY gold 3", "+QUEUED\r\n"),
            (0, "EXEC", "*1\r\n:7\r\n"),
            // EXEC forgets what was watched.
            (0, "WATCH gold", "+OK\r\n"),
            (1, "DECRBY gold 1", ":6\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "DECRBY gold 3", "+QUEUED\r\n"),
            (0, "EXEC", "*-1\r\n"),
            (0, "GET gold", "$1\r\n6\r\n"),
            // As do UNWATCH and DISCARD.
            (0, "WATCH gold", "+OK\r\n"),
            (1, "INCR gold", ":7\r\n"),
            (0, "UNWATCH", "+OK\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "INCR gold", "+QUEUED\r\n"),
            (0, "EXEC", "*1\r\n:8\r\n"),
            (0, "WATCH gold", "+OK\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "DISCARD", "+OK\r\n"),
            (1, "INCR gold", ":9\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "INCR gold", "+QUEUED\r\n"),
            (0, "EXEC", "*1\r\n:10\r\n"),
        ],
    );
}

#[test]
fn a_transaction_of_nothing_still_tells_whether_what_it_watched_stands() {
    let memory = Memory::default();
    check_two(
        &memory,
        &[
            (0, "MULTI", "+OK\r\n"),
            (0, "EXEC", "*0\r\n"),
            (0, "WATCH gold", "+OK\r\n"),
            (0, "GET gold", "$-1\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "EXEC", "*0\r\n"),
            (0, "WATCH gold", "+OK\r\n"),
            (1, "SET gold 1", "+OK\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "EXEC", "*-1\r\n"),
            // What was watched is forgotten.
            (0, "MULTI", "+OK\r\n"),
            (0, "EXEC", "*0\r\n"),
        ],
    );
}

//= docs/redis.md#what-differs-from-redis
//# `EXEC` and `WATCH` answer `CROSSSLOT` when their keys are on several
//# shards.
#[test]
fn keys_watched_or_queued_on_several_shards_are_refused() {
    let memory = Memory::split(b"d");
    check_two(
        &memory,
        &[
            (
                0,
                "WATCH a z",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (0, "MULTI", "+OK\r\n"),
            (0, "SET a 1", "+QUEUED\r\n"),
            (0, "SET z 1", "+QUEUED\r\n"),
            (
                0,
                "EXEC",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (0, "GET a", "$-1\r\n"),
            // Each on its own shard, but not together.
            (0, "WATCH a", "+OK\r\n"),
            (0, "WATCH z", "+OK\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "SET a 1", "+QUEUED\r\n"),
            (
                0,
                "EXEC",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
        ],
    );
}

#[test]
fn a_transaction_in_one_row_runs_after_the_commands_before_it() {
    let memory = Memory::default();
    let answered = row(&memory, &["SET n 1", "MULTI", "INCR n", "EXEC", "GET n"]);
    assert_eq!(
        answered,
        [
            "+OK\r\n",
            "+OK\r\n",
            "+QUEUED\r\n",
            "*1\r\n:2\r\n",
            "$1\r\n2\r\n"
        ]
    );
}

#[test]
fn reset_ends_a_transaction() {
    check(&[
        ("MULTI", "+OK\r\n"),
        ("SET k v", "+QUEUED\r\n"),
        ("RESET", "+RESET\r\n"),
        ("EXEC", "-ERR EXEC without MULTI\r\n"),
        ("GET k", "$-1\r\n"),
    ]);
}

//= docs/redis.md#counters-with-bounds
//# If the sum would leave the bounds, nothing is written and the answer is
//# nil.
#[test]
fn an_add_within_bounds_spends_only_what_is_there() {
    check(&[
        ("SET stamina 15", "+OK\r\n"),
        ("DECRBY stamina 10 MIN 0", ":5\r\n"),
        ("DECRBY stamina 10 MIN 0", "$-1\r\n"),
        ("GET stamina", "$1\r\n5\r\n"),
        ("DECRBY stamina 5 MIN 0", ":0\r\n"),
        ("INCRBY stamina 120 MAX 100", "$-1\r\n"),
        ("INCR stamina MIN 0 MAX 100", ":1\r\n"),
        ("DECR none MIN 0", "$-1\r\n"),
        ("EXISTS none", ":0\r\n"),
        ("DECRBY stamina 1 MIN 5 MAX 4", "-ERR syntax error\r\n"),
    ]);
}

#[test]
fn an_add_out_of_bounds_in_a_row_leaves_the_others() {
    let memory = Memory::default();
    let answered = row(
        &memory,
        &[
            "SET gems 100",
            "DECRBY gems 300 MIN 0",
            "INCR pulls",
            "GET gems",
        ],
    );
    assert_eq!(answered, ["+OK\r\n", "$-1\r\n", ":1\r\n", "$3\r\n100\r\n"]);
}

//= docs/redis.md#counters-with-bounds
//# Inside `MULTI`, a sum out of bounds fails the whole `EXEC`.
#[test]
fn an_add_out_of_bounds_fails_the_whole_transaction() {
    check(&[
        ("SET gems 100", "+OK\r\n"),
        ("MULTI", "+OK\r\n"),
        ("DECRBY gems 300 MIN 0", "+QUEUED\r\n"),
        ("INCR items", "+QUEUED\r\n"),
        (
            "EXEC",
            "-ERR increment or decrement would leave its bounds\r\n",
        ),
        ("GET items", "$-1\r\n"),
        ("MULTI", "+OK\r\n"),
        ("DECRBY gems 30 MIN 0", "+QUEUED\r\n"),
        ("INCR items", "+QUEUED\r\n"),
        ("EXEC", "*2\r\n:70\r\n:1\r\n"),
    ]);
}

#[test]
fn reads_in_a_row_run_at_once_in_their_place() {
    let memory = Memory::default();
    let rounds = check_row(
        &memory,
        &[
            ("SADD a x", ":1\r\n"),
            ("SMEMBERS a", "*1\r\n$1\r\nx\r\n"),
            ("HGETALL h", "*0\r\n"),
            ("LRANGE l 0 -1", "*0\r\n"),
            ("SADD a y", ":1\r\n"),
            ("HSET h f v", ":1\r\n"),
            ("SMEMBERS a", "*2\r\n$1\r\nx\r\n$1\r\ny\r\n"),
            ("HGETALL h", "*2\r\n$1\r\nf\r\n$1\r\nv\r\n"),
            ("ZRANGE z 0 -1", "*0\r\n"),
            ("LPOS l a", "$-1\r\n"),
            ("SCARD a", ":2\r\n"),
        ],
    );
    // Each of the seven reads in a round of its own, and the writes and
    // SCARD in three rows.
    assert_eq!(rounds, 10, "rounds");
}

#[test]
fn a_row_as_wide_as_the_most_runs_in_one_round() {
    let memory = Memory::default();
    let lines: Vec<String> = (0..MOST_ROW).map(|n| format!("GET k{n}")).collect();
    let asked: Vec<(&str, &str)> = lines
        .iter()
        .map(|line| (line.as_str(), "$-1\r\n"))
        .collect();
    assert_eq!(check_row(&memory, &asked), 1, "one round");
    let mut wider = asked.clone();
    wider.push(("GET k", "$-1\r\n"));
    assert_eq!(
        check_row(&memory, &wider),
        2,
        "one more key, one more round"
    );
}
