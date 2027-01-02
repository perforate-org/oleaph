//! A cluster of more nodes than hold each shard: it fills the shards of a
//! node that is lost up again, empties one that is drained, and answers for
//! all its shards from any of its nodes. A node splits a shard on its own, too.

use std::path::PathBuf;

use super::{Console, LONG, ask_for, key_of, own_addr, printed_key};

#[test]
fn a_client_goes_by_what_the_key_command_prints() {
    let dir = tempfile::tempdir().unwrap();
    let url = printed_key(dir.path(), &["--url", "db.example:7000"]);
    let id = url.strip_prefix("oleaph://").unwrap();
    let id = id.strip_suffix("@db.example:7000").unwrap();
    assert!(id.parse::<oleaph_crypto::Principal>().is_ok(), "{url}");
    let secret = printed_key(dir.path(), &["--secret"]);
    assert!(secret.parse::<oleaph_join::secret::SecretText>().is_ok());
    assert_eq!(printed_key(dir.path(), &["--secret"]), secret, "stable");
}

/// The nodes of a cluster, whose directories lie under a root of their own.
struct Nodes {
    root: tempfile::TempDir,
    at: Vec<String>,
}

impl Nodes {
    /// As many as `count`, none of them started.
    fn new(count: usize) -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            at: (0..count).map(|_| own_addr()).collect(),
        }
    }

    fn dir(&self, id: usize) -> PathBuf {
        self.root.path().join(format!("n{id}"))
    }

    /// Where node `id` listens.
    fn at(&self, id: usize) -> &str {
        self.at
            .iter()
            .zip(1..)
            .find(|(_, other)| *other == id)
            .unwrap()
            .0
    }

    /// `<address>` and the key of node `id`, `between` them.
    fn reached(&self, id: usize, between: &str) -> String {
        format!("{}{between}{}", self.at(id), key_of(&self.dir(id)))
    }

    /// Starts node `id`, which knows nodes 1 to 3 and takes a node that is
    /// silent for a second to be lost.
    fn start(&self, id: usize, more: &[&str]) -> Console {
        let own = id.to_string();
        let mut args = vec!["--id", &own, "--listen", self.at(id)];
        // However full the disk of the machine that runs this is.
        args.extend(["--lost-after", "1", "--keep-free", "0"]);
        let others = (1..=3).filter(|other| *other != id);
        let peers: Vec<String> = others
            .map(|other| format!("{other}={}", self.reached(other, ",")))
            .collect();
        for peer in &peers {
            args.extend(["--peer", peer]);
        }
        args.extend(more);
        Console::start(&args, &self.dir(id))
    }
}

/// Waits until `console` says that the shards, `count` of them, are on
/// `nodes`.
fn until_on(console: &mut Console, count: usize, nodes: &str) {
    let mut shards = String::new();
    let mut settled = |asked: &mut Console| {
        shards = asked.ask("shards", count);
        shards.lines().all(|shard| shard.ends_with(nodes))
    };
    // Each round of the checks takes ten seconds, unless replicas move.
    let settles = console.rounds_within("beat", 2 * LONG, &mut settled);
    assert!(settles, "never{nodes}: {shards}");
}

//= docs/cluster.md#add-and-remove-nodes
//# Once three do, the node takes in `s0` alone, and shards move to it on
//# their own.
//= docs/cluster.md#add-and-remove-nodes
//# The other nodes take its replicas over first, so every shard keeps three
//# replicas throughout.
//= docs/cluster.md#where-replicas-are
//# Once it has not answered for 30 minutes, the other nodes copy its shards
//# from the replicas that are left.
//= docs/cluster.md#where-replicas-are
//# If the node comes back later, it drops the replicas it no longer owns
#[test]
fn a_fourth_node_takes_over_for_one_that_is_lost_and_one_that_is_drained() {
    let nodes = Nodes::new(4);
    let mut first = nodes.start(1, &["--found"]);
    let mut second = nodes.start(2, &[]);
    let mut third = nodes.start(3, &[]);
    let mut fourth = nodes.start(4, &[]);
    drop(ask_for(&mut first, "put apple red", 1, "ok"));
    drop(ask_for(&mut first, "split m", 1, "ok"));
    drop(ask_for(&mut first, "put melon green", 1, "ok"));
    let refused = first.ask("drain 2", 1);
    assert!(
        refused.starts_with("error: a shard is kept by 3 nodes"),
        "{refused}"
    );
    let add = format!("add 4 {}", nodes.reached(4, " "));
    assert_eq!(first.ask(&add, 1), "ok on s0", "the meta shard alone");
    until_on(&mut first, 2, " on n1 n2 n3");

    // The fourth holds the meta shard alone, and answers for the others.
    assert!(
        fourth.rounds_until("beat", |fourth| fourth.ask("get apple", 1) == "red"),
        "it hears of the shards"
    );
    drop(ask_for(&mut fourth, "put melon ripe", 1, "ok"));
    assert_eq!(first.ask("get melon", 1), "ripe");
    let backup = nodes.root.path().join("monday");
    let backup = backup.to_str().unwrap();
    let written = fourth.ask(&format!("backup {backup}"), 1);
    assert!(written.starts_with("ok: 3 shards in"), "whole: {written}");
    let still = first.ask("remove 3", 1);
    assert_eq!(still, "error: n3 holds s1, s2: `drain` it first");

    // Killed, not asked to quit.
    third.node.kill().unwrap();
    let _status = third.node.wait().unwrap();
    until_on(&mut first, 2, " on n1 n2 n4");
    assert_eq!(fourth.ask("get apple", 1), "red", "though it does not lead");

    // Back again, it drops what others took over. It takes nothing new in
    // meanwhile.
    let out = first.ask("drain 3", 1);
    assert_eq!(out, "ok: n3 holds no shard; `remove` takes it out");
    let mut back = nodes.start(3, &[]);
    let drops = back.rounds_until("check", |back| {
        back.ask("lead 1 1", 1) == "error: this node holds no replica of s1"
            && back.ask("lead 2 1", 1) == "error: this node holds no replica of s2"
    });
    assert!(drops, "it holds a shard it was left out of");

    assert_eq!(first.ask("undrain 3", 1), "ok");
    // The node that is drained next leads, and is to hand its lead over.
    let leads = first.rounds_until("beat", |first| {
        for console in [&mut *first, &mut fourth] {
            let _unless_it_follows = console.ask("lead 1 2", 1);
        }
        let itself = second.ask("lead 1 2", 1);
        itself.ends_with("n2 is no other voter")
    });
    assert!(leads, "the second never leads");
    let emptied = first.ask("drain 2", 1);
    assert_eq!(emptied, "ok: n2 is being emptied; it holds s1, s2");
    until_on(&mut first, 2, " on n1 n3 n4");
    assert!(first.ask("drain 2", 1).ends_with("`remove` takes it out"));
    // A new shard starts where replicas are to be, whoever asks for it.
    let made = ask_for(&mut second, "space notes cft", 1, "ok");
    assert!(made.starts_with("ok: notes starts as s3"), "{made}");
    drop(ask_for(
        &mut first,
        "space drafts cft",
        1,
        "ok: drafts starts as s4",
    ));
    until_on(&mut first, 4, " on n1 n3 n4");
    drop(ask_for(&mut fourth, "put pear sweet in notes", 1, "ok"));
    // The second holds nothing of the space, and asks who does.
    drop(ask_for(&mut first, "searchable notes text", 1, "ok"));
    let mut found = String::new();
    let finds = second.rounds_within("beat", 2 * LONG, |second| {
        found = second.ask("search notes sweet", 1);
        found == "pear #0 sweet"
    });
    assert!(finds, "{found}");
    let removed = first.rounds_until("beat", |first| first.ask("remove 2", 1) == "ok on s0");
    assert!(removed, "it is out");
    assert_eq!(first.ask("get melon", 1), "ripe");
    for console in [first, back, fourth] {
        assert!(console.quit().is_empty(), "nothing more");
    }
    // It is of no cluster any more.
    second.node.kill().unwrap();
}

//= docs/cluster.md#the-console
//# Nodes also split shards on their own, once they grow too large
//# (`--split-above`)
#[test]
fn a_node_splits_a_shard_that_outgrows_its_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--split-above",
            "512",
            "--found",
        ],
        dir.path(),
    );
    let value = "v".repeat(100);
    for key in ["a", "b", "c", "d", "e", "f"] {
        drop(ask_for(
            &mut console,
            &format!("put {key} {value}"),
            1,
            "ok at",
        ));
    }
    // Six keys of about 120 bytes: the node splits at the middle, d, on its
    // next check, and the halves are under the ceiling.
    let mut shards = String::new();
    assert!(
        console.rounds_until("check", |console| {
            shards = console.ask("shards", 1);
            shards.starts_with("s1 [, d) at e1 in sp0")
        }),
        "never split: {shards}"
    );
    assert_eq!(console.read(1), "s2 [d, ..) at e1 in sp0 on n1", "{shards}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Waits until `console` tells of the level, and then of each node as `nodes`.
fn until_told(console: &mut Console, nodes: [&str; 3]) {
    let level = ["level 1", "level 2 waits until these know it: n1, n2, n3"];
    let all = [level.as_slice(), &nodes].concat().join("\n");
    let mut told = String::new();
    let settles = console.rounds_within("beat", 2 * LONG, |asked| {
        told = asked.ask("level", 5);
        told == all
    });
    assert!(settles, "not {all}: {told}");
}

//= docs/cluster.md#stop-one-node-after-the-other
//# Of each shard that the node holds, enough other replicas keep up to go on
//# without it.
//= docs/cluster.md#stop-one-node-after-the-other
//# The shards that it names would wait for it, as one of their other replicas is
//# down or behind.
#[test]
fn the_console_tells_which_node_may_stop_and_on_which_level_the_cluster_is() {
    let nodes = Nodes::new(3);
    let mut first = nodes.start(1, &["--found"]);
    let second = nodes.start(2, &[]);
    let third = nodes.start(3, &[]);
    drop(ask_for(&mut first, "put apple red", 1, "ok"));
    until_told(
        &mut first,
        [
            "n1 knows level 1, may stop now",
            "n2 knows level 1, may stop now",
            "n3 knows level 1, may stop now",
        ],
    );
    drop(third);
    until_told(
        &mut first,
        [
            "n1 knows level 1, may not stop: s0, s1 would wait",
            "n2 knows level 1, may not stop: s0, s1 would wait",
            "n3 knows level 1, does not answer",
        ],
    );
    assert_eq!(first.ask("level hold", 1), "ok: level 1, held");
    assert_eq!(first.ask("level hold", 1), "error: it does already");
    assert_eq!(first.ask("level resume", 1), "ok: level 1");
    for (turn, refused) in [
        (
            "raise",
            "error: level 2 waits until these know it: n1, n2, n3",
        ),
        ("lower", "error: level 1 is settled already"),
        ("settle", "error: level 1 is settled already"),
    ] {
        assert_eq!(first.ask(&format!("level {turn}"), 1), refused);
    }
    drop(second);
}
