//! What clients get of a server that has little room left.

use futures_util::FutureExt as _;
use oleaph_doors::{Load, Patience, Store};

use crate::connection::{After, Connection, Server};
use crate::frame::Reader;
use crate::keyspace::memory::Memory;
use crate::serve::run;

/// A megabyte, of which the server has room for eight, and one client for
/// half of them.
const MEGABYTE: usize = 1 << 20;

/// What a client gets for `pieces` that arrive one after another where there
/// is little room.
fn told(memory: &Memory, pieces: &[String]) -> Vec<String> {
    let server = Server::default();
    let store = Store::of(8 * MEGABYTE);
    let load = Load::within(&store, None);
    let mut connection = Connection::new(memory, &server, 1).counted_by(&load);
    let mut arrived = Reader::default();
    let told = pieces.iter().map(|piece| {
        let mut told = Vec::new();
        arrived.push(piece.as_bytes());
        let after = run(
            &mut connection,
            &mut arrived,
            &mut told,
            &mut Patience::default(),
        )
        .now_or_never();
        assert_eq!(after.unwrap().unwrap(), After::Open);
        String::from_utf8(told).unwrap()
    });
    told.collect()
}

/// The same of `lines`, each its own piece.
fn each(memory: &Memory, lines: &[&str]) -> Vec<String> {
    let pieces: Vec<_> = lines.iter().map(|line| format!("{line}\r\n")).collect();
    told(memory, &pieces)
}

/// Keys of which `large` holds a value of `megabytes`.
fn holding(megabytes: usize) -> Memory {
    let memory = Memory::default();
    for _ in 0..megabytes {
        let piece = "x".repeat(MEGABYTE);
        let _length = told(
            &memory,
            &[format!(
                "*3\r\n$6\r\nAPPEND\r\n$5\r\nlarge\r\n${MEGABYTE}\r\n{piece}\r\n"
            )],
        );
    }
    memory
}

const OOM: &str =
    "-OOM the server has no room for this now: ask for less at once, or try again\r\n";

//= docs/protection.md#memory-for-requests
//# **Replies count until they are sent.** Commands sent together that read more than there is room for
//# are answered a few at a time.
#[test]
fn many_large_replies_are_sent_a_few_at_a_time() {
    let memory = holding(1);
    let reply = format!("${MEGABYTE}\r\n{}\r\n", "x".repeat(MEGABYTE));
    let asked = "GET large\r\n".repeat(30) + "PING\r\n";
    let [told] = told(&memory, &[asked]).try_into().unwrap();
    assert_eq!(told.len(), 30 * reply.len() + "+PONG\r\n".len());
    assert!(told.starts_with(&reply) && told.ends_with(&format!("{reply}+PONG\r\n")));
}

//= docs/protection.md#memory-for-requests
//# One command that reads more than there is room for is refused with `OOM`
#[test]
fn a_command_that_reads_too_much_is_refused_and_the_next_is_not() {
    let memory = holding(1);
    let many = format!("MGET{}", " large".repeat(5));
    let mut transaction = vec!["MULTI"];
    transaction.extend(["GET large"; 5]);
    transaction.push("EXEC");
    let script = "EVAL \"return {redis.call('GET', 'large')}\" 1 large";
    let mut lines = vec![&*many, "STRLEN large"];
    lines.extend(&transaction);
    lines.extend([script, "STRLEN large"]);
    let told = each(&memory, &lines);
    let length = format!(":{MEGABYTE}\r\n");
    assert_eq!(told[0], OOM);
    assert_eq!(told[1], length);
    assert_eq!(told[8], OOM, "nothing of it ran");
    assert_eq!(told.last(), Some(&length));
}

#[test]
fn what_is_only_told_to_be_there_takes_no_room() {
    let memory = holding(5);
    let lines = [
        ("GET large", OOM),
        ("EXISTS large", ":1\r\n"),
        ("TYPE large", "+string\r\n"),
        ("SETNX large x", ":0\r\n"),
        ("SET large x NX", "$-1\r\n"),
        ("HSET hash field value", ":1\r\n"),
        ("DEL large hash none", ":2\r\n"),
        ("EXISTS large", ":0\r\n"),
    ];
    let asked = lines.map(|(line, _)| line);
    assert_eq!(each(&memory, &asked), lines.map(|(_, told)| told));
}

//= docs/protection.md#memory-for-requests
//# **So does what a connection keeps between its requests**
#[test]
fn what_a_connection_keeps_counts() {
    let memory = Memory::default();
    let value = "x".repeat(MEGABYTE);
    let set = format!("*3\r\n$3\r\nSET\r\n$1\r\nk\r\n${MEGABYTE}\r\n{value}\r\n");
    let mut pieces = vec!["MULTI\r\n".to_owned()];
    pieces.extend(vec![set.clone(); 5]);
    pieces.push("EXEC\r\n".to_owned());
    pieces.extend(["MULTI\r\n".to_owned(), set, "EXEC\r\n".to_owned()]);
    let told = told(&memory, &pieces);
    let queued = "+QUEUED\r\n";
    assert_eq!(told[..6], ["+OK\r\n", queued, queued, queued, OOM, queued]);
    assert!(told[6].starts_with("-EXECABORT "), "{}", told[6]);
    assert_eq!(told[7..], ["+OK\r\n", queued, "*1\r\n+OK\r\n"], "it let go");
}

#[test]
fn names_that_a_connection_watches_or_listens_to_count() {
    let memory = Memory::default();
    let ask = |asks: &str, batch: usize| {
        let names = (0..2000).map(|number| format!(" n{batch}-{number}"));
        format!("{asks}{}", names.collect::<String>())
    };
    for (asks, lets_go) in [("WATCH", "UNWATCH"), ("SUBSCRIBE", "UNSUBSCRIBE")] {
        let asked: Vec<_> = (0..12).map(|batch| ask(asks, batch)).collect();
        let mut lines: Vec<_> = asked.iter().map(String::as_str).collect();
        lines.extend([lets_go, &asked[0]]);
        let told = each(&memory, &lines);
        assert_ne!(told[0], OOM, "{asks}");
        assert_eq!(told[11], OOM, "{asks}");
        assert_ne!(told[13], OOM, "{lets_go}");
    }
}
