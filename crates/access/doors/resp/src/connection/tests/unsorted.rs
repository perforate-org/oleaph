//! Sets: members counted under a head, beside strings and hashes of
//! other names.

use super::{check, check_timed, session};
use crate::keyspace::memory::{Crossing, Memory};

#[test]
fn sets_take_members_once() {
    check(&[
        ("SADD s a b a", ":2\r\n"),
        ("SADD s b c", ":1\r\n"),
        ("SCARD s", ":3\r\n"),
        ("SCARD none", ":0\r\n"),
        ("SISMEMBER s a", ":1\r\n"),
        ("SISMEMBER s z", ":0\r\n"),
        ("SISMEMBER none a", ":0\r\n"),
        ("SMISMEMBER s a z c", "*3\r\n:1\r\n:0\r\n:1\r\n"),
        ("SMEMBERS s", "*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ("SMEMBERS none", "*0\r\n"),
        (
            "SSCAN s 0 MATCH [ab]",
            "*2\r\n$1\r\n0\r\n*2\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("TYPE s", "+set\r\n"),
        ("SREM s a z", ":1\r\n"),
        ("SREM s b c", ":2\r\n"),
        ("EXISTS s", ":0\r\n"),
        ("SMEMBERS s", "*0\r\n"),
    ]);
}

#[test]
fn sets_combine_in_one_slot() {
    check(&[
        ("SADD {p}a 1 2 3", ":3\r\n"),
        ("SADD {p}b 2 3 4", ":3\r\n"),
        ("SINTER {p}a {p}b", "*2\r\n$1\r\n2\r\n$1\r\n3\r\n"),
        (
            "SUNION {p}a {p}b",
            "*4\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n$1\r\n4\r\n",
        ),
        ("SDIFF {p}a {p}b", "*1\r\n$1\r\n1\r\n"),
        (
            "SDIFF {p}a {p}none",
            "*3\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n",
        ),
        ("SINTER {p}a {p}none", "*0\r\n"),
        ("SINTERCARD 2 {p}a {p}b", ":2\r\n"),
        ("SINTERCARD 2 {p}a {p}b LIMIT 1", ":1\r\n"),
    ]);
}

#[test]
fn a_key_holds_a_set_or_another_kind() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SET k v", "+OK\r\n"),
        ("SADD k a", wrong),
        ("SREM k a", wrong),
        ("SISMEMBER k a", wrong),
        ("SCARD k", wrong),
        ("SMEMBERS k", wrong),
        ("SINTER k", wrong),
        ("SADD s a", ":1\r\n"),
        ("HSET s a 1", wrong),
        ("ZADD s 1 a", wrong),
        ("HGETALL s", wrong),
        ("INCR s", wrong),
        ("GET s", "$-1\r\n"),
        ("SET s v", "+OK\r\n"),
        ("TYPE s", "+string\r\n"),
        ("SMEMBERS s", wrong),
        ("DEL s", ":1\r\n"),
        // What the set left behind is gone with it.
        ("SADD s b", ":1\r\n"),
        ("SMEMBERS s", "*1\r\n$1\r\nb\r\n"),
        ("DEL s", ":1\r\n"),
        ("SCARD s", ":0\r\n"),
    ]);
}

#[test]
fn a_set_expires_whole() {
    check_timed(&[
        ("SADD s a b", ":2\r\n"),
        ("EXPIRE s 10", ":1\r\n"),
        ("PTTL s", ":10000\r\n"),
        ("WAIT 10000", ""),
        ("SCARD s", ":0\r\n"),
        ("SISMEMBER s a", ":0\r\n"),
        ("SMEMBERS s", "*0\r\n"),
        ("SADD s c", ":1\r\n"),
        ("SMEMBERS s", "*1\r\n$1\r\nc\r\n"),
    ]);
}

#[test]
fn scans_name_sets_by_their_type() {
    let memory = Memory::default();
    let replies = session(&memory, &["SADD s a b", "SET k v", "SCAN 0 TYPE set"]);
    assert!(replies[2].ends_with("*1\r\n$1\r\ns\r\n"), "{}", replies[2]);
}

#[test]
fn sets_give_up_members_at_random() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SADD s a", ":1\r\n"),
        ("SRANDMEMBER s", "$1\r\na\r\n"),
        (
            "SRANDMEMBER s -3",
            "*3\r\n$1\r\na\r\n$1\r\na\r\n$1\r\na\r\n",
        ),
        ("SRANDMEMBER none", "$-1\r\n"),
        ("SRANDMEMBER none 2", "*0\r\n"),
        ("SRANDMEMBER none -2", "*0\r\n"),
        ("SPOP s", "$1\r\na\r\n"),
        ("EXISTS s", ":0\r\n"),
        ("SPOP s", "$-1\r\n"),
        ("SPOP s 2", "*0\r\n"),
        ("SADD s a b c", ":3\r\n"),
        ("SRANDMEMBER s 5", "*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ("SRANDMEMBER s 0", "*0\r\n"),
        ("SPOP s 0", "*0\r\n"),
        ("SCARD s", ":3\r\n"),
        ("SPOP s 5", "*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ("EXISTS s", ":0\r\n"),
        ("SET k v", "+OK\r\n"),
        ("SPOP k", wrong),
        ("SRANDMEMBER k", wrong),
        ("GET k", "$1\r\nv\r\n"),
    ]);
}

#[test]
fn a_pop_takes_what_it_answers() {
    let memory = Memory::default();
    let replies = session(&memory, &["SADD s a b c d e", "SPOP s 2", "SMEMBERS s"]);
    let [_, popped, left] = replies.as_slice() else {
        panic!("{replies:?}");
    };
    let count = |reply: &str| reply.matches("$1\r\n").count();
    assert_eq!((count(popped), count(left)), (2, 3), "{popped} {left}");
    for member in ["a", "b", "c", "d", "e"] {
        let line = format!("$1\r\n{member}\r\n");
        assert!(
            popped.contains(&line) != left.contains(&line),
            "{member} once: {popped} {left}"
        );
    }
}

#[test]
fn sets_store_what_they_combine() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SADD {p}a 1 2 3", ":3\r\n"),
        ("SADD {p}b 2 3 4", ":3\r\n"),
        ("SET {p}d v", "+OK\r\n"),
        ("EXPIRE {p}d 100", ":1\r\n"),
        ("SINTERSTORE {p}d {p}a {p}b", ":2\r\n"),
        ("TYPE {p}d", "+set\r\n"),
        ("TTL {p}d", ":-1\r\n"),
        ("SMEMBERS {p}d", "*2\r\n$1\r\n2\r\n$1\r\n3\r\n"),
        ("SUNIONSTORE {p}d {p}a {p}b", ":4\r\n"),
        ("SCARD {p}d", ":4\r\n"),
        ("SDIFFSTORE {p}d {p}d {p}a", ":1\r\n"),
        ("SMEMBERS {p}d", "*1\r\n$1\r\n4\r\n"),
        ("SINTERSTORE {p}d {p}a {p}none", ":0\r\n"),
        ("EXISTS {p}d", ":0\r\n"),
        ("SET {p}s v", "+OK\r\n"),
        ("SUNIONSTORE {p}d {p}a {p}s", wrong),
        ("EXISTS {p}d", ":0\r\n"),
    ]);
}

#[test]
fn smove_moves_a_member_it_finds() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SADD {p}a x y", ":2\r\n"),
        ("SMOVE {p}a {p}b x", ":1\r\n"),
        ("SMEMBERS {p}a", "*1\r\n$1\r\ny\r\n"),
        ("SMEMBERS {p}b", "*1\r\n$1\r\nx\r\n"),
        ("SMOVE {p}a {p}b x", ":0\r\n"),
        ("SMOVE {p}none {p}b x", ":0\r\n"),
        ("SMOVE {p}a {p}a y", ":1\r\n"),
        ("SMOVE {p}a {p}a x", ":0\r\n"),
        ("SMOVE {p}a {p}b y", ":1\r\n"),
        ("EXISTS {p}a", ":0\r\n"),
        ("SCARD {p}b", ":2\r\n"),
        ("SET {p}s v", "+OK\r\n"),
        ("SMOVE {p}b {p}s x", wrong),
        ("SMOVE {p}s {p}b x", wrong),
        ("SCARD {p}b", ":2\r\n"),
    ]);
}

#[test]
fn a_member_moves_though_its_set_is_written_meanwhile() {
    let memory = Memory::default();
    let added = session(&memory, &["SADD {p}a x y"]);
    assert_eq!(added, [":2\r\n"]);
    memory.cross(Crossing::Write);
    let moved = session(&memory, &["SMOVE {p}a {p}b x"]);
    assert_eq!(moved, [":1\r\n"], "it read them again");
    memory.cross(Crossing::Silence);
    let answered = session(&memory, &["SMOVE {p}a {p}b y", "SCARD {p}b"]);
    assert!(answered[0].starts_with('-'), "not known: {answered:?}");
    assert_eq!(answered[1], ":1\r\n", "nor tried again");
}
