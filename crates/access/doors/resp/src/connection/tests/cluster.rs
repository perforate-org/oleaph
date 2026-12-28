use std::net::SocketAddr;

use oleaph_storage::group::{Slot, Slots};
use oleaph_storage::{End, Span};

use super::session;
use crate::keyspace::Cluster;
use crate::keyspace::memory::Memory;

/// Node 1's gateway, which leads slots up to 10000; node 2's, at port
/// 6380, leads the rest.
fn two() -> Memory {
    let split = Slot::new(10_000).unwrap().start().to_vec();
    let first = Slots::of(&Span::new(Vec::new(), End::Before(split.clone())).unwrap()).unwrap();
    let rest = Slots::of(&Span::new(split, End::Unbounded).unwrap()).unwrap();
    Memory::clustered(
        Cluster::new(1, SocketAddr::from(([127, 0, 0, 1], 6379)))
            .gateway(2, SocketAddr::from(([127, 0, 0, 1], 6380)))
            .led(first, 1)
            .led(rest, 2),
    )
}

fn check(memory: &Memory, lines: &[(&str, &str)]) {
    let asked: Vec<&str> = lines.iter().map(|(line, _)| *line).collect();
    for ((line, expected), answer) in lines.iter().zip(session(memory, &asked)) {
        assert_eq!(answer, *expected, "{line}");
    }
}

//= docs/redis.md#redis-cluster
//# For a key that another node leads it answers `MOVED <slot> <addr>`
#[test]
fn a_key_of_another_gateway_s_slot_is_moved() {
    // `foo` is in slot 12182, `bar` in 5061, `{b}...` in 3300.
    check(
        &two(),
        &[
            ("SET bar 1", "+OK\r\n"),
            ("GET bar", "$1\r\n1\r\n"),
            ("GET foo", "-MOVED 12182 127.0.0.1:6380\r\n"),
            ("SET foo 1", "-MOVED 12182 127.0.0.1:6380\r\n"),
            ("WATCH foo", "-MOVED 12182 127.0.0.1:6380\r\n"),
            ("HGETALL foo", "-MOVED 12182 127.0.0.1:6380\r\n"),
            ("ZRANGE foo 0 -1", "-MOVED 12182 127.0.0.1:6380\r\n"),
            (
                "HGETALL bar",
                "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n",
            ),
        ],
    );
}

#[test]
fn keys_of_one_command_share_a_slot() {
    check(
        &two(),
        &[
            ("MSET {b}1 x {b}2 y", "+OK\r\n"),
            ("MGET {b}1 {b}2", "*2\r\n$1\r\nx\r\n$1\r\ny\r\n"),
            (
                "MGET bar {b}1",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "DEL bar {b}1",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "WATCH bar {b}1",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "SUNIONSTORE bar {b}1",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "SMOVE {b}1 bar m",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "LMOVE {b}1 bar LEFT LEFT",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            ("MULTI", "+OK\r\n"),
            ("SET {b}1 z", "+QUEUED\r\n"),
            (
                "GET bar",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            (
                "EXEC",
                "-EXECABORT Transaction discarded because of previous errors.\r\n",
            ),
            ("MULTI", "+OK\r\n"),
            ("SET {b}1 z", "+QUEUED\r\n"),
            ("GET {b}2", "+QUEUED\r\n"),
            ("EXEC", "*2\r\n+OK\r\n$1\r\ny\r\n"),
        ],
    );
}

#[test]
fn a_gateway_of_a_cluster_says_so() {
    let memory = two();
    let answers = session(
        &memory,
        &[
            "CLUSTER KEYSLOT foo",
            "CLUSTER MYID",
            "READONLY",
            "ASKING",
            "INFO",
            "HELLO 3",
        ],
    );
    let [keyslot, myid, readonly, asking, info, hello] = answers.as_slice() else {
        panic!("six answers");
    };
    assert_eq!(keyslot, ":12182\r\n");
    assert_eq!(*myid, format!("$40\r\n{:040x}\r\n", 1));
    assert_eq!(readonly, "+OK\r\n");
    assert_eq!(asking, "+OK\r\n");
    assert!(info.contains("redis_mode:cluster\r\n"), "{info}");
    assert!(info.contains("cluster_enabled:1\r\n"), "{info}");
    assert!(hello.contains("mode\r\n$7\r\ncluster"), "{hello}");
}

#[test]
fn a_gateway_alone_has_no_cluster() {
    let memory = Memory::default();
    check(
        &memory,
        &[
            (
                "CLUSTER INFO",
                "-ERR This instance has cluster support disabled\r\n",
            ),
            (
                "CLUSTER SLOTS",
                "-ERR This instance has cluster support disabled\r\n",
            ),
            ("CLUSTER NOPE", "-ERR syntax error\r\n"),
            ("READWRITE", "+OK\r\n"),
            ("MGET bar foo", "*2\r\n$-1\r\n$-1\r\n"),
        ],
    );
    let info = session(&memory, &["INFO"]).pop().unwrap();
    assert!(info.contains("redis_mode:standalone\r\n"), "{info}");
    assert!(info.contains("cluster_enabled:0\r\n"), "{info}");
}
