//! Lists: values in order under a head, beside the other kinds of
//! other names.

use super::{check, check_timed, session};
use crate::keyspace::memory::Memory;

const WRONG: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

#[test]
fn lists_push_and_pop_at_either_end() {
    check(&[
        ("RPUSH l a b", ":2\r\n"),
        ("LPUSH l z y", ":4\r\n"),
        (
            "LRANGE l 0 -1",
            "*4\r\n$1\r\ny\r\n$1\r\nz\r\n$1\r\na\r\n$1\r\nb\r\n",
        ),
        ("LLEN l", ":4\r\n"),
        ("LLEN none", ":0\r\n"),
        ("TYPE l", "+list\r\n"),
        ("LPUSHX none a", ":0\r\n"),
        ("RPUSHX l c", ":5\r\n"),
        ("EXISTS none", ":0\r\n"),
        ("LPOP l", "$1\r\ny\r\n"),
        ("RPOP l 2", "*2\r\n$1\r\nc\r\n$1\r\nb\r\n"),
        ("LPOP l 0", "*0\r\n"),
        ("LPOP none", "$-1\r\n"),
        ("LPOP none 2", "*-1\r\n"),
        ("RPOP l 9", "*2\r\n$1\r\na\r\n$1\r\nz\r\n"),
        ("EXISTS l", ":0\r\n"),
    ]);
}

#[test]
fn lists_read_by_index() {
    check(&[
        ("RPUSH l a b c d", ":4\r\n"),
        ("LINDEX l 0", "$1\r\na\r\n"),
        ("LINDEX l -1", "$1\r\nd\r\n"),
        ("LINDEX l 4", "$-1\r\n"),
        ("LINDEX none 0", "$-1\r\n"),
        ("LRANGE l 1 2", "*2\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ("LRANGE l -2 99", "*2\r\n$1\r\nc\r\n$1\r\nd\r\n"),
        ("LRANGE l 3 1", "*0\r\n"),
        ("LRANGE none 0 -1", "*0\r\n"),
    ]);
}

#[test]
fn lists_are_edited_in_place() {
    check(&[
        ("RPUSH l a b a c a", ":5\r\n"),
        ("LSET l 1 B", "+OK\r\n"),
        ("LSET l -1 A", "+OK\r\n"),
        ("LSET l 9 x", "-ERR index out of range\r\n"),
        ("LSET none 0 x", "-ERR no such key\r\n"),
        ("LINSERT l BEFORE B x", ":6\r\n"),
        ("LINSERT l AFTER c y", ":7\r\n"),
        ("LINSERT l AFTER none y", ":-1\r\n"),
        ("LINSERT none AFTER a y", ":0\r\n"),
        (
            "LRANGE l 0 -1",
            "*7\r\n$1\r\na\r\n$1\r\nx\r\n$1\r\nB\r\n$1\r\na\r\n$1\r\nc\r\n$1\r\ny\r\n$1\r\nA\r\n",
        ),
        ("LREM l -1 a", ":1\r\n"),
        ("LREM l 0 x", ":1\r\n"),
        ("LTRIM l 1 -2", "+OK\r\n"),
        ("LRANGE l 0 -1", "*3\r\n$1\r\nB\r\n$1\r\nc\r\n$1\r\ny\r\n"),
        ("LTRIM l 5 9", "+OK\r\n"),
        ("EXISTS l", ":0\r\n"),
    ]);
}

#[test]
fn lists_move_values_in_one_slot() {
    check(&[
        ("RPUSH {p}a 1 2 3", ":3\r\n"),
        ("LMOVE {p}a {p}b RIGHT LEFT", "$1\r\n3\r\n"),
        ("RPOPLPUSH {p}a {p}b", "$1\r\n2\r\n"),
        ("LMOVE {p}a {p}a LEFT RIGHT", "$1\r\n1\r\n"),
        ("LRANGE {p}b 0 -1", "*2\r\n$1\r\n2\r\n$1\r\n3\r\n"),
        ("LMOVE {p}none {p}b LEFT LEFT", "$-1\r\n"),
        ("SET {p}s v", "+OK\r\n"),
        ("LMOVE {p}a {p}s LEFT LEFT", WRONG),
        ("LRANGE {p}a 0 -1", "*1\r\n$1\r\n1\r\n"),
    ]);
}

#[test]
fn lists_find_values() {
    check(&[
        ("RPUSH l a b c 1 2 3 c c", ":8\r\n"),
        ("LPOS l c", ":2\r\n"),
        ("LPOS l c RANK 2", ":6\r\n"),
        ("LPOS l c RANK -1", ":7\r\n"),
        ("LPOS l c COUNT 2", "*2\r\n:2\r\n:6\r\n"),
        ("LPOS l c COUNT 0 RANK -1", "*3\r\n:7\r\n:6\r\n:2\r\n"),
        ("LPOS l c COUNT 0 MAXLEN 3", "*1\r\n:2\r\n"),
        ("LPOS l z", "$-1\r\n"),
        ("LPOS l z COUNT 0", "*0\r\n"),
        ("LPOS none z", "$-1\r\n"),
    ]);
}

#[test]
fn a_key_holds_a_list_or_another_kind() {
    check(&[
        ("SET k v", "+OK\r\n"),
        ("LPUSH k a", WRONG),
        ("LPOP k", WRONG),
        ("LLEN k", WRONG),
        ("LRANGE k 0 -1", WRONG),
        ("LINDEX k 0", WRONG),
        ("LPOS k a", WRONG),
        ("RPUSH l a", ":1\r\n"),
        ("SADD l a", WRONG),
        ("GET l", "$-1\r\n"),
        ("SET l v", "+OK\r\n"),
        ("TYPE l", "+string\r\n"),
        ("LLEN l", WRONG),
        ("DEL l", ":1\r\n"),
        ("RPUSH l b", ":1\r\n"),
        ("DEL l", ":1\r\n"),
        // What the list left behind is gone with it.
        ("RPUSH l c", ":1\r\n"),
        ("LRANGE l 0 -1", "*1\r\n$1\r\nc\r\n"),
    ]);
}

#[test]
fn a_list_expires_whole() {
    check_timed(&[
        ("RPUSH l a b", ":2\r\n"),
        ("EXPIRE l 10", ":1\r\n"),
        ("PTTL l", ":10000\r\n"),
        ("WAIT 10000", ""),
        ("LLEN l", ":0\r\n"),
        ("LRANGE l 0 -1", "*0\r\n"),
        ("RPUSH l c", ":1\r\n"),
        ("LRANGE l 0 -1", "*1\r\n$1\r\nc\r\n"),
    ]);
}

#[test]
fn a_search_of_a_short_list_reads_it_once() {
    let memory = Memory::default();
    let _pushed = session(&memory, &["RPUSH l a b"]);
    let before = memory.rounds();
    let replies = session(&memory, &["LPOS l z", "LPOS l z RANK -1"]);
    assert_eq!(replies, ["$-1\r\n", "$-1\r\n"]);
    assert_eq!(memory.rounds() - before, 2, "a round each");
}

#[test]
fn scans_name_lists_by_their_type() {
    let memory = Memory::default();
    let replies = session(&memory, &["RPUSH l a", "SET k v", "SCAN 0 TYPE list"]);
    assert!(replies[2].ends_with("*1\r\n$1\r\nl\r\n"), "{}", replies[2]);
}

#[test]
fn a_long_list_is_read_a_window_at_a_time() {
    let memory = Memory::default();
    let most = usize::try_from(oleaph_client::MOST_RANKED).unwrap();
    let values: Vec<String> = (0..most + 3).map(|at| at.to_string()).collect();
    let push = format!("RPUSH l {}", values.join(" "));
    let last = values.last().unwrap();
    let replies = session(
        &memory,
        &[
            &push,
            "LRANGE l 0 -1",
            "LRANGE l -2 -1",
            &format!("LPOS l {last}"),
            "LPOS l 0 RANK -1",
        ],
    );
    let whole = &replies[1];
    assert!(
        whole.starts_with(&format!("*{}\r\n$1\r\n0\r\n", most + 3)),
        "{:?}",
        whole.get(..20)
    );
    assert!(whole.ends_with(&format!("${}\r\n{last}\r\n", last.len())));
    assert_eq!(replies[3], format!(":{}\r\n", most + 2));
    assert_eq!(replies[4], ":0\r\n");
}

#[test]
fn blocking_pops_take_what_is_there_or_time_out() {
    // Before any that waits for as long as it takes.
    check(&[
        ("RPUSH b x", ":1\r\n"),
        ("BLPOP a b 0.01", "*2\r\n$1\r\nb\r\n$1\r\nx\r\n"),
    ]);
    check(&[
        ("RPUSH b x y", ":2\r\n"),
        ("BLPOP a b 0", "*2\r\n$1\r\nb\r\n$1\r\nx\r\n"),
        ("BRPOP b 0.01", "*2\r\n$1\r\nb\r\n$1\r\ny\r\n"),
        ("BLPOP a b 0.01", "*-1\r\n"),
        ("RPUSH a 1 2", ":2\r\n"),
        ("BLMOVE a c RIGHT LEFT 0", "$1\r\n2\r\n"),
        ("BRPOPLPUSH a c 0", "$1\r\n1\r\n"),
        ("LRANGE c 0 -1", "*2\r\n$1\r\n1\r\n$1\r\n2\r\n"),
        ("BRPOPLPUSH a c 0.01", "$-1\r\n"),
        ("SET s v", "+OK\r\n"),
        ("BLPOP s 0", WRONG),
    ]);
}
