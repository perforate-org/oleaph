//! What a node does once the others of its shards are gone.

use std::net::UdpSocket;
use std::path::Path;

use super::{Console, ask_for, key_of};

#[test]
fn a_node_whose_quorum_is_gone_answers_its_console_and_quits() {
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    // Held until both are known, so that they are not the same.
    let sockets = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
    let [first, second] = sockets.map(|socket| socket.local_addr().unwrap().to_string());
    let start = |id, listen: &str, dir: &Path, other: String, more: &[&str]| {
        let args = ["--id", id, "--listen", listen, "--peer", &other];
        Console::start(&[&args[..], more].concat(), dir)
    };
    let [one, two] = [dirs[0].path(), dirs[1].path()];
    let of = |id, listen: &str, dir| format!("{id}={listen},{}", key_of(dir));
    let mut left = start("1", &first, one, of(2, &second, two), &["--found"]);
    let mut gone = start("2", &second, two, of(1, &first, one), &[]);
    drop(ask_for(&mut left, "put a 1", 1, "ok at"));
    // Killed, not asked to quit, so that it leads and logs a write that
    // nobody takes.
    gone.node.kill().unwrap();
    let _status = gone.node.wait().unwrap();
    let written = left.ask("put a 2", 1);
    assert!(written.starts_with("error"), "no quorum: {written}");
    // By now it knows no leader of the shard, nor of the meta shard. To wait
    // out an election for each is longer than `ask` allows.
    let written = left.ask("put a 3", 1);
    assert!(written.starts_with("error"), "no quorum: {written}");
    assert!(left.ask("help", 1).starts_with("commands:"), "it answers");
    assert!(left.quit().is_empty(), "nothing more");
}
