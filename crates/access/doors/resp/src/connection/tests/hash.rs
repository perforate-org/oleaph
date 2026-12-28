//! Hashes: fields counted under a head, beside strings of other names.

use super::{check, check_timed, check_two, session};
use crate::keyspace::memory::Memory;

#[test]
fn hashes_are_set_and_read() {
    check(&[
        ("HSET h a 1 b 2", ":2\r\n"),
        ("HSET h a 3 c 4", ":1\r\n"),
        ("HGET h a", "$1\r\n3\r\n"),
        ("HGET h z", "$-1\r\n"),
        ("HGET none a", "$-1\r\n"),
        ("HMGET h a z c", "*3\r\n$1\r\n3\r\n$-1\r\n$1\r\n4\r\n"),
        ("HLEN h", ":3\r\n"),
        ("HLEN none", ":0\r\n"),
        ("HEXISTS h b", ":1\r\n"),
        ("HEXISTS h z", ":0\r\n"),
        ("HSTRLEN h c", ":1\r\n"),
        ("HSETNX h a 9", ":0\r\n"),
        ("HSETNX h d 5", ":1\r\n"),
        ("HMSET h e 6", "+OK\r\n"),
        (
            "HKEYS h",
            "*5\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\nd\r\n$1\r\ne\r\n",
        ),
        ("HDEL h a z b", ":2\r\n"),
        (
            "HGETALL h",
            "*6\r\n$1\r\nc\r\n$1\r\n4\r\n$1\r\nd\r\n$1\r\n5\r\n$1\r\ne\r\n$1\r\n6\r\n",
        ),
        ("HVALS h", "*3\r\n$1\r\n4\r\n$1\r\n5\r\n$1\r\n6\r\n"),
        ("HGETALL none", "*0\r\n"),
        ("TYPE h", "+hash\r\n"),
        ("EXISTS h none h", ":2\r\n"),
        ("HDEL h c d e", ":3\r\n"),
        ("EXISTS h", ":0\r\n"),
        ("TYPE h", "+none\r\n"),
    ]);
}

#[test]
fn hash_fields_add_within_their_bounds() {
    check(&[
        ("HINCRBY p gold 10", ":10\r\n"),
        ("HINCRBY p gold -4 MIN 0", ":6\r\n"),
        ("HINCRBY p gold -7 MIN 0", "$-1\r\n"),
        ("HGET p gold", "$1\r\n6\r\n"),
        ("HSET p name x", ":1\r\n"),
        (
            "HINCRBY p name 1",
            "-ERR value is not an integer or out of range\r\n",
        ),
        ("HLEN p", ":2\r\n"),
    ]);
}

//= docs/redis.md#what-differs-from-redis
//# `GET` of a hash answers nil. `SET NX` over a hash answers `WRONGTYPE`.
#[test]
fn a_key_holds_a_string_or_a_hash() {
    let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    check(&[
        ("SET s v", "+OK\r\n"),
        ("HSET s a 1", wrong),
        ("HGET s a", wrong),
        ("HGETALL s", wrong),
        ("HLEN s", wrong),
        ("HINCRBY s a 1", wrong),
        ("HDEL s a", wrong),
        ("HSET h a 1", ":1\r\n"),
        ("INCR h", wrong),
        ("APPEND h x", wrong),
        ("GETDEL h", wrong),
        ("SETNX h v", wrong),
        ("SET h v NX", wrong),
        // Reads of a string answer nothing for a hash.
        ("GET h", "$-1\r\n"),
        ("SET h v", "+OK\r\n"),
        ("TYPE h", "+string\r\n"),
        ("HGET h a", wrong),
        ("DEL h", ":1\r\n"),
        // What the hash left behind is gone with it.
        ("HSET h b 2", ":1\r\n"),
        ("HGETALL h", "*2\r\n$1\r\nb\r\n$1\r\n2\r\n"),
        ("DEL h s none", ":2\r\n"),
        ("HGETALL h", "*0\r\n"),
    ]);
}

#[test]
fn a_hash_expires_whole() {
    check_timed(&[
        ("HSET h a 1 b 2", ":2\r\n"),
        ("TTL h", ":-1\r\n"),
        ("EXPIRE h 10", ":1\r\n"),
        ("HSET h c 3", ":1\r\n"),
        ("PTTL h", ":10000\r\n"),
        ("WAIT 9999", ""),
        ("HLEN h", ":3\r\n"),
        ("WAIT 1", ""),
        ("HLEN h", ":0\r\n"),
        ("HGET h a", "$-1\r\n"),
        ("HGETALL h", "*0\r\n"),
        ("TTL h", ":-2\r\n"),
        ("EXISTS h", ":0\r\n"),
        ("HSET h d 4", ":1\r\n"),
        ("HKEYS h", "*1\r\n$1\r\nd\r\n"),
        ("TTL h", ":-1\r\n"),
        ("PERSIST h", ":0\r\n"),
        ("EXPIRE none 10", ":0\r\n"),
    ]);
}

#[test]
fn fields_a_string_left_behind_read_as_no_hash() {
    check_timed(&[
        ("HSET h a 1", ":1\r\n"),
        ("SET h x PX 10", "+OK\r\n"),
        ("WAIT 10", ""),
        ("HGETALL h", "*0\r\n"),
        ("HLEN h", ":0\r\n"),
        ("HSET h b 2", ":1\r\n"),
        ("HKEYS h", "*1\r\n$1\r\nb\r\n"),
    ]);
}

#[test]
fn persisting_a_hash_keeps_its_fields() {
    check_timed(&[
        ("HSET h a 1", ":1\r\n"),
        ("EXPIRE h 10", ":1\r\n"),
        ("PERSIST h", ":1\r\n"),
        ("WAIT 10000", ""),
        ("HGETALL h", "*2\r\n$1\r\na\r\n$1\r\n1\r\n"),
        ("TTL h", ":-1\r\n"),
        ("PEXPIRE h 0", ":1\r\n"),
        ("HLEN h", ":0\r\n"),
        ("HSET h b 2", ":1\r\n"),
        ("HKEYS h", "*1\r\n$1\r\nb\r\n"),
    ]);
}

#[test]
fn a_write_to_a_field_breaks_a_watch_on_its_hash() {
    let memory = Memory::default();
    check_two(
        &memory,
        &[
            (0, "HSET h a 1", ":1\r\n"),
            (0, "WATCH h", "+OK\r\n"),
            (1, "HSET h a 2", ":0\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "HINCRBY h a 1", "+QUEUED\r\n"),
            (0, "EXEC", "*-1\r\n"),
            (0, "MULTI", "+OK\r\n"),
            (0, "HINCRBY h a 1", "+QUEUED\r\n"),
            (0, "HGET h a", "+QUEUED\r\n"),
            (0, "EXEC", "*2\r\n:3\r\n$1\r\n3\r\n"),
        ],
    );
}

#[test]
fn scans_name_hashes_once() {
    let memory = Memory::default();
    let replies = session(
        &memory,
        &[
            "HSET h a 1 b 2 c 3",
            "SET s v",
            "KEYS *",
            "SCAN 0 TYPE hash",
            "SCAN 0 TYPE string",
        ],
    );
    // In the order of their slots: "s" falls in 3828, "h" in 11694.
    assert_eq!(replies[2], "*2\r\n$1\r\ns\r\n$1\r\nh\r\n", "each name once");
    assert!(replies[3].contains("$1\r\nh\r\n") && !replies[3].contains("$1\r\ns\r\n"));
    assert!(!replies[4].contains("$1\r\nh\r\n"));
}

#[test]
fn hashes_on_two_shards_stay_whole() {
    let memory = Memory::split(b"d");
    check_two(
        &memory,
        &[
            (0, "HSET a x 1", ":1\r\n"),
            (0, "HSET z x 1", ":1\r\n"),
            (0, "HGETALL z", "*2\r\n$1\r\nx\r\n$1\r\n1\r\n"),
            (0, "DEL a z", ":2\r\n"),
            (0, "EXISTS a z", ":0\r\n"),
        ],
    );
}
