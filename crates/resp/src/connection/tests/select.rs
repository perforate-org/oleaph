//! `SELECT`: each number a keyspace of its own, chosen per connection.

use std::num::NonZeroU32;

use super::{Connection, Server, one};
use crate::connection::Databases;
use crate::keyspace::memory::Memory;

/// Databases 0 and 2, each in memory of its own.
fn two() -> Databases<Memory> {
    let number = NonZeroU32::MIN.saturating_add(1);
    Databases::new(Memory::default()).numbered(number, Memory::default())
}

/// Runs each line on `connection`, and shows each reply as RESP.
fn said(connection: &mut Connection<'_, Memory>, lines: &[(&str, &str)]) {
    for (line, expected) in lines {
        let reply = one(connection, line);
        let mut out = Vec::new();
        reply.encode(connection.protocol(), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), *expected, "{line}");
    }
}

#[test]
fn each_number_names_its_own_keys() {
    let two = NonZeroU32::MIN.saturating_add(1);
    let databases = Databases::new("zero")
        .numbered(two, "old")
        .numbered(two, "two");
    assert_eq!(databases.get(0), Some(&"zero"));
    assert_eq!(databases.get(1), None);
    assert_eq!(databases.get(2), Some(&"two"));
}

#[test]
fn each_database_keeps_keys_of_its_own() {
    let (databases, server) = (two(), Server::default());
    let mut first = databases.connect(&server, 1);
    let mut other = databases.connect(&server, 2);
    said(
        &mut first,
        &[
            ("SET k zero", "+OK\r\n"),
            ("SELECT 2", "+OK\r\n"),
            ("GET k", "$-1\r\n"),
            ("SET k two", "+OK\r\n"),
            ("SELECT 1", "-ERR DB index is out of range\r\n"),
            ("SELECT -1", "-ERR DB index is out of range\r\n"),
            ("GET k", "$3\r\ntwo\r\n"),
            ("SELECT 0", "+OK\r\n"),
            ("GET k", "$4\r\nzero\r\n"),
            ("SELECT 2", "+OK\r\n"),
        ],
    );
    // One connection's choice is its own.
    said(&mut other, &[("GET k", "$4\r\nzero\r\n")]);
    // RESET takes a connection back to database 0.
    said(
        &mut first,
        &[("RESET", "+RESET\r\n"), ("GET k", "$4\r\nzero\r\n")],
    );
}

#[test]
fn a_transaction_watches_in_the_database_it_runs_in() {
    let (databases, server) = (two(), Server::default());
    let mut connection = databases.connect(&server, 1);
    let mut other = databases.connect(&server, 2);
    said(
        &mut connection,
        &[
            ("WATCH k", "+OK\r\n"),
            ("SELECT 0", "+OK\r\n"),
            (
                "SELECT 2",
                "-ERR SELECT of another database while keys are watched: UNWATCH first\r\n",
            ),
            ("UNWATCH", "+OK\r\n"),
            ("SELECT 2", "+OK\r\n"),
            ("WATCH k", "+OK\r\n"),
        ],
    );
    // A write to the same key in database 0 is not one to database 2.
    said(&mut other, &[("SET k zero", "+OK\r\n")]);
    said(
        &mut connection,
        &[
            ("MULTI", "+OK\r\n"),
            ("SET k two", "+QUEUED\r\n"),
            ("EXEC", "*1\r\n+OK\r\n"),
        ],
    );
    said(
        &mut other,
        &[
            ("SELECT 2", "+OK\r\n"),
            ("WATCH k", "+OK\r\n"),
            ("SET k again", "+OK\r\n"),
            ("MULTI", "+OK\r\n"),
            ("SET k late", "+QUEUED\r\n"),
            ("EXEC", "*-1\r\n"),
            ("GET k", "$5\r\nagain\r\n"),
        ],
    );
}

#[test]
fn a_connection_to_one_keyspace_selects_only_database_0() {
    let (memory, server) = (Memory::default(), Server::default());
    let mut connection = Connection::new(&memory, &server, 1);
    said(
        &mut connection,
        &[
            ("SELECT 0", "+OK\r\n"),
            ("SELECT 2", "-ERR DB index is out of range\r\n"),
        ],
    );
}
