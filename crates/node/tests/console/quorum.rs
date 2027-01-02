//! What a node does once the others of its shards are gone.

use std::path::Path;

use super::{Console, key_of, own_addr};

#[test]
fn a_node_whose_quorum_is_gone_answers_its_console_and_quits() {
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let [first, second] = [(); 2].map(|()| own_addr());
    let start = |id, listen: &str, dir: &Path, other: String, more: &[&str]| {
        let args = ["--id", id, "--listen", listen, "--peer", &other];
        Console::start(&[&args[..], more].concat(), dir)
    };
    let [one, two] = [dirs[0].path(), dirs[1].path()];
    let of = |id, listen: &str, dir| format!("{id}={listen},{}", key_of(dir));
    let mut left = start("1", &first, one, of(2, &second, two), &["--found"]);
    let mut gone = start("2", &second, two, of(1, &first, one), &[]);
    // Either may be elected, and the one that stays is to lead.
    let is_led = left.rounds_until("beat", |left| {
        let _unless_it_follows = gone.ask("lead 1 1", 1);
        left.ask("put a 1", 1).starts_with("ok at")
    });
    assert!(is_led, "the one that stays leads");
    // Killed, not asked to quit, so that it leads and logs a write that
    // nobody takes.
    gone.node.kill().unwrap();
    let _status = gone.node.wait().unwrap();
    let written = left.ask("put a 2", 1);
    assert!(written.starts_with("error"), "no quorum: {written}");
    // By now it knows no leader of the shard, nor of the meta shard. To wait
    // out an election for each is longer than `ask` allows.
    let again = left.ask("put a 3", 1);
    assert!(again.starts_with("error"), "no quorum: {again}");
    assert!(left.ask("help", 1).starts_with("commands:"), "it answers");
    let warned = "node warn  s0 has no leader that this node knows of on n1";
    let is_noted = |console: &mut Console| {
        // Two shards, and the node that does not answer.
        let noted = console.ask("logs @node --level warn --text leader", 3);
        noted.contains(warned) && noted.contains("\nn2 did not answer: ")
    };
    // Each time it waits for the node that is gone, and so not for nothing.
    assert!((0..1_000).any(|_| is_noted(&mut left)));
    assert!(left.quit().is_empty(), "nothing more");
}
