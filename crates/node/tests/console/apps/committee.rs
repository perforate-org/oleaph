//! A node that alone decides a Byzantine fault tolerant space.

use super::{Console, alone, key_of, once, principal_of};

/// A node that alone decides the BFT space `ledger`, whose controller
/// is the client of the first of `clients`: its console, where it answers
/// HTTP, and its charter.
pub(in super::super) fn committee_of_one(
    dir: &std::path::Path,
    clients: (&std::path::Path, &std::path::Path),
) -> (Console, String, String) {
    committee_with(&[], dir, clients)
}

/// The same of a node that is started with `options` besides.
pub(in super::super) fn committee_with(
    options: &[&str],
    dir: &std::path::Path,
    clients: (&std::path::Path, &std::path::Path),
) -> (Console, String, String) {
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let charter = dir.join("charter");
    let controller = principal_of(clients.0);
    std::fs::write(
        &charter,
        format!(
            "shard 40\nspace 7 ledger\ncontroller {controller}\n{}",
            alone(dir, 40, &listen)
        ),
    )
    .unwrap();
    let charter = charter.to_str().unwrap().to_owned();
    let (client_key, stranger_key) = (key_of(clients.0), key_of(clients.1));
    let args = [
        "--id",
        "1",
        "--listen",
        &listen,
        "--client",
        &client_key,
        "--client",
        &stranger_key,
        "--bft",
        &charter,
        "--http",
        "127.0.0.1:0",
        "--found",
    ];
    let console = Console::start(&[args.as_slice(), options].concat(), dir);
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    (console, addr, charter)
}

/// Runs `oleaph` once with `command`, joining as the client of `joins`,
/// on the space `ledger` of `charter`.
pub(in super::super) fn on_ledger(
    (command, joins, charter): (&str, &std::path::Path, &str),
    rest: &[&str],
) -> (bool, String) {
    let common = [
        "--dir",
        joins.to_str().unwrap(),
        "--charter",
        charter,
        "--space",
        "ledger",
    ];
    once(command, &[common.as_slice(), rest].concat())
}
