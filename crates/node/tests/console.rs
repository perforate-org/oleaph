//! The `oleaph` binary, driven through its console like an operator would.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[path = "console/apps.rs"]
mod apps;
#[path = "console/archive.rs"]
mod archive;
#[path = "console/browser.rs"]
mod browser;
#[path = "console/doors/changes.rs"]
mod changes;
#[path = "console/daemon.rs"]
mod daemon;
#[path = "console/doors/edge.rs"]
mod edge;
#[path = "../../search/follow/tests/postgres/server.rs"]
mod elsewhere;
#[path = "console/doors/engine.rs"]
mod engine;
#[path = "console/gql.rs"]
mod gql;
#[path = "console/doors/jobs.rs"]
mod jobs;
#[path = "console/lasting.rs"]
mod lasting;
#[path = "console/ledger.rs"]
mod ledger;
#[path = "console/nodes.rs"]
mod nodes;
#[path = "console/objects.rs"]
mod objects;
#[path = "console/doors/ports.rs"]
mod ports;
#[path = "console/doors/postgres.rs"]
mod postgres;
#[path = "console/quorum.rs"]
mod quorum;
#[path = "console/doors/redis.rs"]
mod redis;
#[path = "console/search.rs"]
mod search;
#[path = "console/tenants.rs"]
mod tenants;

use ledger::{hand_ledger_over, renew_ledger, split_ledger};
use ports::own_addr;
use redis::talk;

const OLEAPH: &str = env!("CARGO_BIN_EXE_oleaph");

//= docs/cluster.md#start-three-nodes
//# `oleaph key` makes the secret, or reads the one that is there, and prints
//# the public key
#[test]
fn key_prints_the_same_key_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let key = || {
        let output = Command::new(OLEAPH)
            .arg("key")
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "key succeeds");
        String::from_utf8(output.stdout).unwrap()
    };
    let first = key();
    assert!(
        first.starts_with("ml-dsa-65:"),
        "names its algorithm: {first:?}"
    );
    assert_eq!(
        first.trim().len(),
        10 + 2 * 1952,
        "and the key in hex: {first:?}"
    );
    assert_eq!(key(), first, "stable");
}

#[test]
fn the_program_says_its_version() {
    let (went, said) = once("--version", &[]);
    assert!(went);
    assert_eq!(said, concat!("oleaph ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_bad_command_line_fails_with_a_message() {
    let output = Command::new(OLEAPH).arg("serve").output().unwrap();
    assert!(!output.status.success(), "fails");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("oleaph: expected"), "explains: {stderr}");
    assert!(output.stdout.is_empty(), "nothing on stdout");
}

/// How long the console may take to answer one line: a node that hangs
/// fails the test instead of hanging it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// Asks `line`, a write, which the console makes once its shard elected
/// a leader: it is answered `ok at`, or the test fails with `never`.
fn until_ok(ask: &mut impl FnMut(&str, usize) -> String, line: &str, never: &str) {
    let answer = ask(line, 1);
    assert!(answer.starts_with("ok at"), "{never}: {answer}");
}

/// How many rounds of a chore, a tenth of a second apart while somebody waits
/// for them, a test waits through for what it expects: a minute at least, so
/// that a node that never gets there fails the test well before a mutation
/// test's clock runs out.
const LONG: usize = 600;

/// A running node, driven through its console.
struct Console {
    node: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Console {
    /// Runs `oleaph run` with `args` and `--dir <dir>`, and waits for it
    /// to say it is ready.
    fn start(args: &[&str], dir: &Path) -> Self {
        Self::telling(args, dir, Stdio::inherit())
    }

    /// The same, where `errors` takes what the node says on stderr.
    fn telling(args: &[&str], dir: &Path, errors: Stdio) -> Self {
        let mut node = Command::new(OLEAPH)
            .arg("run")
            .args(args)
            .arg("--dir")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors)
            .spawn()
            .unwrap();
        let stdin = node.stdin.take().unwrap();
        let stdout = BufReader::new(node.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        // Stops at the end of the output, or once the console is gone.
        drop(std::thread::spawn(move || {
            let _sent: Result<(), _> = stdout
                .lines()
                .map_while(Result::ok)
                .try_for_each(|line| send.send(line));
        }));
        let console = Self { node, stdin, lines };
        let banner = console.read(1);
        assert!(banner.starts_with("ready"), "banner: {banner}");
        console
    }

    /// Sends `line` and reads an answer of `lines` lines.
    fn ask(&mut self, line: &str, lines: usize) -> String {
        writeln!(self.stdin, "{line}").unwrap();
        self.read(lines)
    }

    /// Reads an answer of `lines` lines, or of one that says what went
    /// wrong: an error takes one line, whatever the answer would.
    fn read(&self, lines: usize) -> String {
        let mut answer = vec![self.line()];
        if !answer.iter().any(|first| first.starts_with("error")) {
            answer.extend((1..lines).map(|_| self.line()));
        }
        answer.join("\n")
    }

    fn line(&self) -> String {
        self.lines
            .recv_timeout(ANSWER_TIMEOUT)
            .unwrap_or_else(|error| panic!("no answer: {error}"))
    }

    /// Says `quit`, checks that the node stops cleanly, and returns what it
    /// said after.
    fn quit(mut self) -> Vec<String> {
        writeln!(self.stdin, "quit").unwrap();
        assert!(self.node.wait().unwrap().success(), "quits cleanly");
        self.lines.iter().collect()
    }

    /// Waits until the node's next round of `chore` is done, which comes soon
    /// as this waits for it, or hears that no round comes because nothing is
    /// left to do.
    fn after(&mut self, chore: &str) {
        let answer = self.ask(&format!("after {chore}"), 1);
        assert!(
            [
                format!("ok: {chore} ran"),
                format!("ok: nothing to {chore}")
            ]
            .contains(&answer),
            "a round of {chore}: {answer}"
        );
    }

    /// Waits through rounds of `chores`, one of each in turn, as each may go
    /// on from what the one before did, until `done` holds, at most [`LONG`]
    /// times, and says whether it came to hold.
    fn rounds_until(&mut self, chores: &str, done: impl FnMut(&mut Self) -> bool) -> bool {
        self.rounds_within(chores, LONG, done)
    }

    /// As [`Console::rounds_until`], but at most `limit` times.
    fn rounds_within(
        &mut self,
        chores: &str,
        limit: usize,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> bool {
        for _ in 0..limit {
            if done(self) {
                return true;
            }
            chores.split(' ').for_each(|chore| self.after(chore));
        }
        done(self)
    }
}

#[test]
fn a_single_node_cluster_takes_writes_and_reads_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    let mut ask = |line: &str, lines: usize| console.ask(line, lines);
    assert!(ask("help", 1).starts_with("commands:"), "help");
    until_ok(&mut ask, "put greeting hello", "never became the leader");
    assert_eq!(ask("get greeting", 1), "hello", "read back");
    assert_eq!(ask("get missing", 1), "(none)", "absent");
    // The meta shard elects its own leader, which the console waits for.
    assert_eq!(
        ask("shards", 1),
        "s1 [, ..) at e0 in sp0 on n1",
        "one shard"
    );
    let members = ask("members", 4);
    assert!(
        members.starts_with("s0 [, ..) at e0 in sp0\nvoter 1 127.0.0.1:"),
        "the meta shard: {members}"
    );
    assert!(
        members.contains("\ns1 [, ..) at e0 in sp0\nvoter 1 127.0.0.1:"),
        "the first shard: {members}"
    );
    assert!(
        ask("promote 7", 1).starts_with("error on s0: n7 cannot vote yet"),
        "a stranger cannot be promoted"
    );
    assert_eq!(
        ask("remove 1", 1),
        "error on s0: Raft refused the request: a change of members must leave a voter",
        "nor the only voter removed"
    );
    assert_eq!(
        ask("lead 1 1", 1),
        "error on s1: Raft refused the request: n1 is no other voter",
        "a lone voter has none to hand its lead to"
    );
    assert_eq!(
        ask("lead 9 2", 1),
        "error: this node holds no replica of s9",
        "nor a shard it does not hold"
    );
    assert_eq!(
        ask("split m", 1),
        "ok: s1 [, m) at e1 in sp0 | s2 [m, ..) at e1 in sp0",
        "split"
    );
    until_ok(
        &mut ask,
        "put melon green",
        "the new shard never elected a leader",
    );
    assert_eq!(ask("get melon", 1), "green", "read from the new shard");
    assert_eq!(ask("get greeting", 1), "hello", "still in the first");
    assert_eq!(
        ask("shards", 2),
        "s1 [, m) at e1 in sp0 on n1\ns2 [m, ..) at e1 in sp0 on n1",
        "the registry records both halves"
    );
    assert_eq!(
        ask("space payments cft", 1),
        "ok: payments starts as s3 [, ..) at e0 in sp1",
        "a space of its own"
    );
    assert_eq!(
        ask("space payments cft", 1),
        "error: there is a space of that name already: sp1 cft",
        "a name once"
    );
    until_ok(
        &mut ask,
        "put melon red in payments",
        "the space's shard never elected a leader",
    );
    assert_eq!(ask("get melon in payments", 1), "red", "its own value");
    assert_eq!(ask("get melon", 1), "green", "the default's, apart");
    assert_eq!(
        ask("get melon in ledger", 1),
        "error: there is no space ledger",
        "no such space"
    );
    let me = key_of(dir.path());
    assert_eq!(
        console.ask(&format!("add 1 127.0.0.1:1 {me}"), 1),
        "error on s0: Raft refused the request: the members would stay as they are",
        "a voter is no learner"
    );
    let other = tempfile::tempdir().unwrap();
    let add = format!("add 4 127.0.0.1:1 {}", key_of(other.path()));
    let added = console.ask(&add, 1);
    assert!(added.starts_with("ok on s0, s1"), "{added}");
    assert_eq!(console.ask(&add, 1), added, "asked again, it is one still");
    payments_settings(&mut console, dir.path());
    operator_moves_keys(&mut console, dir.path());
    assert!(console.quit().is_empty(), "says nothing after quit");
}

/// The operator sets how the space payments, in the cluster in
/// `dir`, keeps its writes and protects its logs.
fn payments_settings(console: &mut Console, dir: &Path) {
    assert_eq!(
        console.ask("durability payments interval 50", 1),
        "ok: sp1 cft keeps writes interval 50ms, on each node within 5s",
        "synced every so often"
    );
    assert_eq!(
        console.ask("durability ledger sync", 1),
        "error: there is no space ledger",
        "no such space"
    );
    assert!(
        console
            .ask("durability payments never", 1)
            .starts_with("commands:"),
        "no such durability"
    );
    assert_eq!(
        console.ask("protection payments signed", 1),
        "ok: sp1 cft keeps its logs signed, on each node within 5s",
        "signed logs"
    );
    assert_eq!(signed_segments(dir), 0, "every log checksummed");
    // The node keeps the space as the meta shard records it on a
    // round of its own, and the replica signs what it writes after. The
    // space syncs every 50 ms, after it acknowledges a write, so a
    // signed segment may reach the disk a while after the write does.
    assert!(
        console.rounds_until("keep", |console| {
            let written = console
                .ask("put melon red in payments", 1)
                .starts_with("ok at");
            written && signed_segments(dir) > 0
        }),
        "the space's replica signs its log"
    );
    assert_eq!(
        console.ask("protection ledger signed", 1),
        "error: there is no space ledger",
        "no such space"
    );
    assert!(
        console
            .ask("protection payments sealed", 1)
            .starts_with("commands:"),
        "no such protection"
    );
    assert_eq!(
        console.ask("spaces", 2),
        "default sp0 cft sync checksummed\npayments sp1 cft interval 50ms signed",
        "both spaces"
    );
}

/// How many segments of the logs under `dir` are signed, as flag bit 0
/// of their header says.
fn signed_segments(dir: &Path) -> usize {
    let mut segments = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|extension| extension == "wal") {
                segments.push(path);
            }
        }
    }
    segments
        .iter()
        .filter(|path| {
            std::fs::read(path)
                .unwrap_or_default()
                .get(6)
                .is_some_and(|flags| flags & 1 == 1)
        })
        .count()
}

/// Only the region's operator moves keys: the node in `dir` claims the
/// region for its caller key, records moves, then hands the region to
/// another key and may move no more.
fn operator_moves_keys(console: &mut Console, dir: &Path) {
    assert_eq!(
        console.ask("move payments a..m to pages", 1),
        "error: no operator has claimed the region: `operator` first",
        "nobody yet"
    );
    let caller = principal_of(dir);
    assert_eq!(
        console.ask("operator", 1),
        format!("ok: operator {caller}, handover 0"),
        "claimed"
    );
    assert_eq!(
        console.ask("move payments a..m to pages", 1),
        "ok: move 0: payments a..m to pages, recorded",
        "the operator moves keys"
    );
    // The node gives the space's replica pages to keep the span in,
    // and it reads as it did.
    let pages = dir.join("shards").join("3").join("pages");
    assert!(
        console.rounds_until("keep", |_| pages.is_dir()),
        "the replica keeps the span in pages"
    );
    assert_eq!(
        console.ask("get melon in payments", 1),
        "red",
        "read as before"
    );
    // The meta shard's replica keeps its keys in memory, whatever the
    // default space's moves say.
    assert_eq!(
        console.ask("move default n.. to pages", 1),
        "ok: move 1: default n.. to pages, recorded",
        "the default space's keys"
    );
    let shards = dir.join("shards");
    assert!(
        console.rounds_until("keep", |_| shards.join("2").join("pages").is_dir()),
        "the default's second shard"
    );
    assert!(
        !shards.join("0").join("pages").exists(),
        "not the meta shard"
    );
    assert_eq!(console.ask("get melon", 1), "green", "read as before");
    assert_eq!(
        console.ask("move payments m.. into ledger", 1),
        "error: there is no space ledger",
        "into a space there is"
    );
    assert_eq!(
        console.ask("move payments m.. into default", 1),
        "error: sp0 cft is not byzantine fault tolerant: moves go into a bft one",
        "into a bft one"
    );
    let moves = console.ask("moves", 3);
    assert!(
        moves.starts_with(&format!(
            "operator {caller}, handover 0\nmove 0: payments a..m to pages by {caller}: ordered"
        )),
        "{moves}"
    );
    operator_flushes_keys(console);
    let other = tempfile::tempdir().unwrap();
    let other_key = caller_key_of(other.path());
    assert_eq!(
        console.ask(&format!("operator {other_key}"), 1),
        format!("ok: operator {}, handover 1", principal_of(other.path())),
        "handed over"
    );
    assert_eq!(
        console.ask("move payments m.. to pages", 1),
        "error: only the region's operator moves its keys",
        "no longer"
    );
    assert_eq!(
        console.ask("operator", 1),
        "error: only the region's operator hands it over",
        "nor takes it back"
    );
}

/// The region's operator flushes a span of `payments` into the default
/// space: each round writes what changed, and carries deletes; once
/// stopped, a flush runs no more.
fn operator_flushes_keys(console: &mut Console) {
    assert_eq!(
        console.ask("move payments a..m flush payments", 1),
        "error: a flush writes into another space",
        "not into itself"
    );
    assert_eq!(
        console.ask("move payments a..z flush default carry", 1),
        "ok: move 2: payments a..z to flush default carry, recorded",
        "recorded"
    );
    assert_eq!(
        console.ask("flush 2", 1),
        "ok: flush 2, round 1: 1 parcels written, 0 unchanged, 0 left for the next",
        "the first round"
    );
    assert_eq!(console.ask("get melon", 1), "red", "flushed");
    assert_eq!(console.ask("get greeting", 1), "(none)", "a delete carried");
    assert_eq!(
        console.ask("flush 2", 1),
        "ok: flush 2, round 2: 0 parcels written, 1 unchanged, 0 left for the next",
        "nothing changed"
    );
    assert_eq!(
        console.ask("flush 0", 1),
        "error: no flush 0 goes on",
        "a move to pages is no flush"
    );
    let moves = console.ask("moves", 4);
    assert!(moves.ends_with(", flushed 2 times"), "{moves}");
    assert_eq!(console.ask("stop 2", 1), "ok: move 2 stopped", "stopped");
    assert_eq!(
        console.ask("stop 2", 1),
        "error: move 2 is stopped already",
        "once"
    );
    assert_eq!(
        console.ask("stop 9", 1),
        "error: there is no move 9",
        "none"
    );
    assert_eq!(
        console.ask("flush 2", 1),
        "error: no flush 2 goes on",
        "a flush stopped runs no more"
    );
    // A flush that runs on its own once its space holds more than a
    // byte, on the node that leads the shard where its span starts; and
    // one whose space never holds that much.
    assert_eq!(
        console.ask("move payments a..z flush default above 1", 1),
        "ok: move 3: payments a..z to flush default above 1, recorded",
        "on its own"
    );
    assert_eq!(
        console.ask("move payments a..z flush default above 1000000000", 1),
        "ok: move 4: payments a..z to flush default above 1000000000, recorded",
        "not yet"
    );
    // The first round runs at once, the next a tick later: by then the
    // other flush would have run too, were it due.
    // A slow machine may see it only after more rounds than two.
    let flushed_twice = |listed: &str| {
        listed
            .lines()
            .filter(|line| line.starts_with("move 3:"))
            .filter_map(|line| line.rsplit_once(", flushed ")?.1.strip_suffix(" times"))
            .any(|times| times.parse::<u64>().unwrap() >= 2)
    };
    let mut listed = String::new();
    assert!(
        console.rounds_until("keep", |console| {
            listed = console.ask("moves", 6);
            flushed_twice(&listed)
        }),
        "{listed}"
    );
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with("move 4:") && line.ends_with(": ordered")),
        "{listed}"
    );
    assert_eq!(console.ask("stop 3", 1), "ok: move 3 stopped", "stopped");
    assert_eq!(console.ask("stop 4", 1), "ok: move 4 stopped", "stopped");
}

#[test]
fn a_node_that_holds_no_shard_says_so() {
    let dir = tempfile::tempdir().unwrap();
    // A peer to trust, which does not run: the node waits to be added.
    let founder = tempfile::tempdir().unwrap();
    let peer = format!("1=127.0.0.1:9,{}", key_of(founder.path()));
    let args = ["--id", "2", "--listen", "127.0.0.1:0", "--peer", &peer];
    let mut console = Console::start(&args, dir.path());
    for line in ["get k", "put k v", "del k", "split k"] {
        assert_eq!(
            console.ask(line, 1),
            "error: no shard on this node holds the key",
            "{line}"
        );
    }
    assert_eq!(
        console.ask("shards", 1),
        "error: this node holds no replica of the meta shard",
        "no registry to read"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_that_joins_with_no_peer_to_trust_will_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(OLEAPH)
        .args(["run", "--id", "2", "--listen", "127.0.0.1:0", "--dir"])
        .arg(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success(), "fails");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("needs --peer"), "explains: {stderr}");
}

/// The key `oleaph key` prints for `dir`.
fn key_of(dir: &Path) -> String {
    printed_key(dir, &[])
}

/// What `oleaph key <dir>` prints with `flags`.
fn printed_key(dir: &Path, flags: &[&str]) -> String {
    let output = Command::new(OLEAPH)
        .arg("key")
        .arg(dir)
        .args(flags)
        .output()
        .unwrap();
    assert!(output.status.success(), "key succeeds");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Runs `oleaph client` with `args`: whether it succeeded, and what it
/// printed on stdout and stderr.
fn client(args: &[&str]) -> (bool, String) {
    once("client", args)
}

/// Runs `oleaph <command>` with `args` to its end: whether it succeeded,
/// and what it showed.
fn once(command: &str, args: &[&str]) -> (bool, String) {
    let output = Command::new(OLEAPH)
        .arg(command)
        .args(args)
        .output()
        .unwrap();
    let mut shown = String::from_utf8(output.stdout).unwrap();
    shown.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.success(), shown.trim().to_owned())
}

/// What `oleaph mcp` with `args` answers the requests `lines`, one a
/// line, before its input ends.
fn mcp(args: &[&str], lines: &[String]) -> String {
    let mut child = Command::new(OLEAPH)
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for line in lines {
        writeln!(input, "{line}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    let mut shown = String::from_utf8(output.stdout).unwrap();
    shown.push_str(&String::from_utf8(output.stderr).unwrap());
    shown
}

//= docs/cluster.md#clients
//# runs the operations it is given (`get <key>`, `put <key> <value>`, `del
//# <key>`) as one transaction, across shards if need be
#[test]
fn a_trusted_client_runs_a_transaction_across_shards() {
    let (node_dir, client_dir, stranger_dir) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let node_key = key_of(node_dir.path());
    let client_key = key_of(client_dir.path());
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--client",
            &client_key,
            "--found",
        ],
        node_dir.path(),
    );
    // The console waits for leaders before it writes or splits.
    until_ok(
        &mut |line, lines| console.ask(line, lines),
        "put a 0",
        "never became the leader",
    );
    let split = console.ask("split m", 1);
    assert!(split.starts_with("ok"), "split: {split}");
    // The meta shard and both halves, each with its one voter.
    let members = console.ask("members", 6);
    let addr = members
        .lines()
        .nth(1)
        .and_then(|voter| voter.split_whitespace().nth(2))
        .unwrap_or_else(|| panic!("an address: {members}"))
        .to_owned();
    let peer = format!("1={addr},{node_key}");
    let dir = client_dir.path().to_str().unwrap();
    let wrote = client(&[
        "--dir", dir, "--peer", &peer, "put", "a", "1", "put", "z", "2",
    ]);
    assert!(wrote.0 && wrote.1.starts_with("committed at"), "{wrote:?}");
    let (read, shown) = client(&[
        "--dir", dir, "--peer", &peer, "get", "a", "get", "z", "get", "q",
    ]);
    assert!(read, "reads: {shown}");
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(
        lines.get(..3),
        Some(["a = 1", "z = 2", "q = (none)"].as_slice()),
        "{shown}"
    );
    assert_eq!(console.ask("get z", 1), "2", "the node sees it");
    assert_eq!(console.ask("collect", 1), "ok: forgotten", "collected");
    let stranger = stranger_dir.path().to_str().unwrap();
    let (refused, said) = client(&["--dir", stranger, "--peer", &peer, "get", "a"]);
    assert!(!refused, "a stranger is not served");
    let told = format!("oleaph: the node at {addr} does not let this client's key in");
    assert_eq!(said, told, "and is told so");
    redis_clients_read_and_write(dir, &peer);
    daemon::a_program_lives_as_long_as_its_runner(dir, &peer);
    search::clients_search_across_shards(&mut console, dir, &peer);
    search::an_ai_remembers_and_asks_over_mcp(&mut console, dir, &peer);
    apps::an_ai_calls_a_procedure_over_mcp(&mut console, dir, &peer);
    // The node reaps the value that expired now and then on its own, so
    // this pass may find it gone already; the next finds nothing.
    console.after("reap");
    let reaped = console.ask("reap", 1);
    assert!(
        ["ok: reaped 0", "ok: reaped 1"].contains(&reaped.as_str()),
        "{reaped}"
    );
    assert_eq!(console.ask("reap", 1), "ok: reaped 0", "reaped");
    assert!(console.quit().is_empty(), "nothing more");
}

/// An `oleaph redis` that joins as `args` say, and where it serves
/// `space` to Redis clients.
fn redis(args: &[&str], space: &str) -> (Child, String) {
    let mut gateway = Command::new(OLEAPH)
        .arg("redis")
        .args(args)
        .args(["--space", space, "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    let _read = BufReader::new(gateway.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let addr = ready
        .trim()
        .strip_prefix(&format!("serving {space} to Redis clients at "))
        .unwrap_or_else(|| panic!("serving: {ready:?}"));
    (gateway, addr.to_owned())
}

/// Serves the default space to Redis clients through `oleaph redis`
/// with the client key in `dir`, and talks RESP to it.
fn redis_clients_read_and_write(dir: &str, peer: &str) {
    let (mut gateway, addr) = redis(&["--dir", dir, "--peer", peer], "default");
    // `a` was written as a plain key, not as a Redis key: Redis clients
    // do not see it.
    talk(
        &addr,
        concat!(
            "GET a\r\nSET r v\r\nGET r\r\nSET e v PX 1\r\nPTTL r\r\nHSET h f x\r\nHGETALL h\r\n",
            "ZADD z 2 a 1 b\r\nZREVRANGE z 0 0\r\nZRANK z a\r\n",
            "EVAL return(redis.call('INCR',KEYS[1])) 1 n\r\n",
            "EVAL return(redis.call('INCR',KEYS[1])) 1 n\r\n",
            "*3\r\n$8\r\nFUNCTION\r\n$4\r\nLOAD\r\n$105\r\n#!lua name=t\nredis.register_function('bump', function(keys) return redis.call('INCRBY', keys[1], 10) end)\r\n",
            "FCALL bump 1 n\r\n",
        ),
        concat!(
            "$-1\r\n+OK\r\n$1\r\nv\r\n+OK\r\n:-1\r\n:1\r\n*2\r\n$1\r\nf\r\n$1\r\nx\r\n",
            ":2\r\n*1\r\n$1\r\na\r\n:1\r\n",
            ":1\r\n:2\r\n",
            "$1\r\nt\r\n:12\r\n",
        ),
    );
    gateway.kill().unwrap();
    let _status = gateway.wait().unwrap();
}

/// Asks `line`, which the console answers once the shards it touches
/// elected their leaders, and checks that the answer starts with
/// `expected`. Returns the answer.
fn ask_for(console: &mut Console, line: &str, lines: usize, expected: &str) -> String {
    let answer = console.ask(line, lines);
    assert!(answer.starts_with(expected), "{line}: {answer}");
    answer
}

//= docs/install.md#which-versions-go-together
//# A node refuses a directory, a backup or an archive that another version
//# wrote, unless the two go together in this way.
#[test]
fn a_node_refuses_the_data_of_another_release() {
    let dir = tempfile::tempdir().unwrap();
    let start = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let mut console = Console::start(&start, dir.path());
    drop(ask_for(&mut console, "put apple red", 1, "ok at"));
    assert!(console.quit().is_empty(), "nothing more");
    let refused = || {
        let mut node = Command::new(OLEAPH);
        let output = node.arg("run").args(start).arg("--dir").arg(dir.path());
        let output = output.stdin(Stdio::null()).output().unwrap();
        assert!(!output.status.success(), "it does not start");
        String::from_utf8(output.stderr).unwrap()
    };
    let release = dir.path().join("release");
    let own = release.join(env!("CARGO_PKG_VERSION"));
    std::fs::rename(&own, release.join("7.7.0-alpha.1")).unwrap();
    let of_another = refused();
    let named = of_another.contains("is of Oleaph 7.7.0-alpha.1");
    assert!(named, "{of_another}");
    std::fs::remove_dir_all(&release).unwrap();
    let of_none = refused();
    let unnamed = of_none.contains("does not say which release");
    assert!(unnamed, "{of_none}");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(&own, "").unwrap();
    let mut again = Console::start(&start, dir.path());
    assert_eq!(ask_for(&mut again, "get apple", 1, "red"), "red");
    assert!(again.quit().is_empty(), "nothing more");
}

#[test]
fn a_backup_restores_as_a_new_cluster() {
    let (old, new, backups) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let backup = backups.path().join("monday");
    let backup_arg = backup.to_str().unwrap();
    let mut first = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        old.path(),
    );
    drop(ask_for(&mut first, "put apple red", 1, "ok at"));
    drop(ask_for(&mut first, "split m", 1, "ok"));
    drop(ask_for(&mut first, "put melon green", 1, "ok at"));
    assert_eq!(
        first.ask(&format!("backup {backup_arg}"), 1),
        format!("ok: 3 shards in {backup_arg}"),
        "the meta shard and both halves"
    );
    assert!(
        first
            .ask(&format!("backup {backup_arg}"), 1)
            .starts_with("error"),
        "not over a backup"
    );
    assert!(first.quit().is_empty(), "nothing more");

    let mut second = Console::start(
        &[
            "--id",
            "2",
            "--listen",
            "127.0.0.1:0",
            "--restore",
            backup_arg,
        ],
        new.path(),
    );
    assert_eq!(ask_for(&mut second, "get apple", 1, "red"), "red", "left");
    assert_eq!(
        ask_for(&mut second, "get melon", 1, "green"),
        "green",
        "right"
    );
    drop(ask_for(&mut second, "put kiwi brown", 1, "ok at"));
    assert_eq!(
        ask_for(&mut second, "shards", 2, "s1 [, m) at e1 in sp0 on n2"),
        "s1 [, m) at e1 in sp0 on n2\ns2 [m, ..) at e1 in sp0 on n2",
        "the new node holds every shard"
    );
    assert_eq!(
        ask_for(&mut second, "split t", 1, "ok"),
        "ok: s2 [m, t) at e2 in sp0 | s3 [t, ..) at e2 in sp0",
        "ids go on from the backup's"
    );
    assert!(second.quit().is_empty(), "nothing more");
    // Restarting with the same flag goes on from what the node holds.
    let mut again = Console::start(
        &[
            "--id",
            "2",
            "--listen",
            "127.0.0.1:0",
            "--restore",
            backup_arg,
        ],
        new.path(),
    );
    assert_eq!(ask_for(&mut again, "get kiwi", 1, "brown"), "brown", "kept");
    assert!(again.quit().is_empty(), "nothing more");
}

/// Asks the node at `addr` for `path` over HTTP; the whole response.
fn http_get(addr: &str, path: &str) -> String {
    use std::io::Read as _;
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nhost: oleaph\r\n\r\n").unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// Where `console`, just started with `--metrics`, says it serves them.
fn metrics_at(console: &Console) -> String {
    let announced = console.read(1);
    announced
        .strip_prefix("metrics at http://")
        .and_then(|rest| rest.strip_suffix("/metrics"))
        .unwrap_or_else(|| panic!("an address: {announced}"))
        .to_owned()
}

#[test]
fn a_node_serves_its_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--metrics",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let addr = metrics_at(&console);
    drop(ask_for(&mut console, "put apple red", 1, "ok at"));
    drop(ask_for(
        &mut console,
        "durability default interval 40",
        1,
        "ok: sp0 cft keeps writes interval 40ms",
    ));
    // The node keeps its replicas as the record says on its next look.
    let kept = "oleaph_raft_flush_millis{shard=\"1\"} 40\n";
    let mut page = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            page = http_get(&addr, "/metrics");
            page.contains(kept)
        }),
        "{kept:?} in {page}"
    );
    assert!(
        page.contains("oleaph_raft_flush_millis{shard=\"0\"} 0\n"),
        "the meta shard syncs each write: {page}"
    );
    assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
    for expected in [
        "content-type: text/plain; version=0.0.4\r\n",
        "# TYPE oleaph_shard_leader gauge\n",
        "oleaph_shard_leader{shard=\"1\"} 1\n",
        "oleaph_shard_keys{shard=\"1\"} 1\n",
        "# TYPE oleaph_commit_seconds histogram\n",
    ] {
        assert!(page.contains(expected), "{expected:?} in {page}");
    }
    let commits = page
        .lines()
        .find_map(|line| line.strip_prefix("oleaph_commit_seconds_count{shard=\"1\"} "))
        .and_then(|count| count.parse::<u64>().ok());
    assert!(commits.is_some_and(|count| count > 0), "commits: {page}");
    assert!(
        page.contains("oleaph_chunks_lacking 0\n"),
        "of its large objects: {page}"
    );
    assert!(
        !page.contains("oleaph_archive"),
        "it has no archive: {page}"
    );
    assert!(
        http_get(&addr, "/").starts_with("HTTP/1.1 404 Not Found\r\n"),
        "elsewhere"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// The key and principal of the operator whose secret, apart from its
/// node's, `oleaph operator key` keeps beside the node's in `dir`.
fn operator_of(dir: &Path) -> (String, String) {
    let output = Command::new(OLEAPH)
        .args(["operator", "key"])
        .arg(dir.join("operator.key"))
        .output()
        .unwrap();
    assert!(output.status.success(), "operator key succeeds");
    let printed = String::from_utf8(output.stdout).unwrap();
    let (key, principal) = printed.trim().split_once('\n').unwrap();
    assert!(key.starts_with("ml-dsa-87:"), "{key}");
    (key.to_owned(), principal.to_owned())
}

/// What a console printed for the operator to sign, the line `printed`.
const FOR_THE_OPERATOR: &str = "# for its operator: oleaph operator sign <secret> ";

/// The `signature` line the operator of the node in `dir` signs the
/// statement in `printed`, as a console prints it, with.
fn operator_signs(dir: &Path, printed: &str) -> String {
    let statement = printed.strip_prefix(FOR_THE_OPERATOR).unwrap();
    let output = Command::new(OLEAPH)
        .args(["operator", "sign"])
        .arg(dir.join("operator.key"))
        .arg(statement)
        .output()
        .unwrap();
    assert!(output.status.success(), "operator sign succeeds");
    let signature = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    assert!(signature.starts_with("signature ml-dsa-87:"), "{signature}");
    signature
}

/// The key the node in `dir` votes with in the first epoch of `shard`.
fn vote_key_of(dir: &Path, shard: u64) -> String {
    printed_key(dir, &["--vote", &shard.to_string()])
}

/// The key a registry knows the node in `dir` by.
fn enrolment_key_of(dir: &Path) -> String {
    printed_key(dir, &["--enrolment"])
}

/// The line that makes the node in `dir`, which listens at `listen`, the
/// member `id`, run by `operator`, of the charter of `shard`.
fn member_line(dir: &Path, shard: u64, listen: &str, (id, operator): (u64, &str)) -> String {
    let (transport, vote) = (key_of(dir), vote_key_of(dir, shard));
    format!("member {id} {listen} {transport} {vote} {operator}\n")
}

/// The line that makes the node in `dir`, which listens at `listen`, the
/// one member of the charter of `shard`.
fn alone(dir: &Path, shard: u64, listen: &str) -> String {
    member_line(dir, shard, listen, (1, "alice"))
}

/// The proposal that has the one member of `shard`, the node `console`
/// runs, go on under the key it votes with next, which it posts.
fn renewal(console: &mut Console, shard: u64) -> String {
    let printed = console.ask(&format!("renew {shard}"), 3);
    let head = format!("shard {shard}\nepoch ");
    assert!(printed.starts_with(&head), "a proposal: {printed}");
    format!("{}\n", printed.replace("<operator>", "alice"))
}

/// The key the node in `dir` signs as a caller with: an operator's.
fn caller_key_of(dir: &Path) -> String {
    printed_key(dir, &["--caller-key"])
}

/// The principal the node in `dir` signs as a caller.
fn principal_of(dir: &Path) -> String {
    printed_key(dir, &["--caller"])
}

/// What a node that keeps its files in `dir` says as it will not start by
/// `charter`.
fn refused(charter: &Path, dir: &Path) -> String {
    let output = Command::new(OLEAPH)
        .args(["run", "--id", "1", "--listen", "127.0.0.1:0", "--bft"])
        .arg(charter)
        .arg("--dir")
        .arg(dir)
        .output()
        .unwrap();
    assert!(!output.status.success(), "fails");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn a_node_runs_the_bft_shards_its_charters_seat_it_in() {
    let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (transport, vote) = (key_of(dir.path()), vote_key_of(dir.path(), 40));
    assert!(vote.starts_with("ml-dsa-65-ed25519:"), "a key: {vote}");
    assert_ne!(vote, transport, "of its own");
    assert_eq!(vote, vote_key_of(dir.path(), 40), "drawn once");
    assert_ne!(vote, vote_key_of(dir.path(), 41), "for one shard");
    let charter = dir.path().join("charter");

    // A charter that seats the node under keys not its own.
    let swapped = format!("member 1 127.0.0.1:1 {vote} {transport} alice\n");
    std::fs::write(&charter, format!("shard 40\n{swapped}")).unwrap();
    let stderr = refused(&charter, other.path());
    assert!(
        stderr.contains("another transport key"),
        "explains: {stderr}"
    );

    // Under a key it does not vote with there it runs, and says so: a node
    // whose disk lost that key serves its other shards.
    let enrolment = enrolment_key_of(dir.path());
    let another = format!("member 1 127.0.0.1:1 {transport} {enrolment} alice\n");
    std::fs::write(&charter, format!("shard 40\n{another}")).unwrap();
    let errors = dir.path().join("errors");
    let mute = ["--id", "1", "--listen", "127.0.0.1:0", "--bft"];
    let mute = [&mute[..], &[charter.to_str().unwrap()]].concat();
    let says = |args: &[&str]| {
        let into = Stdio::from(std::fs::File::create(&errors).unwrap());
        let answers = Console::telling(args, dir.path(), into).quit();
        (answers, std::fs::read_to_string(&errors).unwrap())
    };
    let (_, said) = says(&mute);
    assert!(said.contains("--vote"), "explains: {said}");
    std::fs::remove_dir_all(dir.path().join("bft/40")).unwrap();

    // A committee of one runs, and runs again from its journal.
    let seat = alone(dir.path(), 40, "127.0.0.1:1");
    std::fs::write(&charter, format!("shard 40\n{seat}")).unwrap();
    let charter = charter.to_str().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--bft", charter];
    let (answers, vain) = says(&args);
    assert!(answers.is_empty(), "runs");
    assert!(!vain.contains("--vote"), "it votes: {vain}");
    assert!(dir.path().join("bft/40").is_dir(), "its journal");
    let args = [&args[..], &["--metrics", "127.0.0.1:0"]].concat();
    let mut again = Console::start(&args, dir.path());
    let page = http_get(&metrics_at(&again), "/metrics");
    let abreast = "oleaph_committee_member_behind{shard=\"40\"} 0\n";
    assert!(page.contains(abreast), "of itself alone: {page}");
    let backup = other.path().join("backup");
    let told = again.ask(&format!("backup {}", backup.display()), 1);
    assert!(told.starts_with("ok: 0 shards in "), "{told}");
    assert!(told.contains("1 BFT shards are not in it"), "{told}");
    assert!(again.quit().is_empty(), "again");
}

#[test]
fn a_committee_endorses_and_makes_the_change_a_proposal_names() {
    let dir = tempfile::tempdir().unwrap();
    let vote = vote_key_of(dir.path(), 40);
    let member = alone(dir.path(), 40, "127.0.0.1:1");
    let charter = dir.path().join("charter");
    std::fs::write(&charter, format!("shard 40\n{member}")).unwrap();
    let charter = charter.to_str().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--bft", charter];
    let mut console = Console::start(&args, dir.path());
    let committee = console.ask("committees", 2);
    assert!(
        committee.starts_with("s40 epoch 0\nvoter 1 127.0.0.1:1"),
        "{committee}"
    );

    let vouchers = console.ask("vouchers", 2);
    let lines: Vec<&str> = vouchers.lines().collect();
    assert!(
        lines[0].starts_with("peer 40 ") && lines[1] == format!("voter 1 {vote}"),
        "the lines that make it a peer: {vouchers}"
    );

    let file = dir.path().join("proposal");
    let carried = format!("# under the same key, in the next epoch\nshard 40\nepoch 1\n{member}");
    std::fs::write(&file, &carried).unwrap();
    let refused = console.ask(&format!("endorse {}", file.display()), 1);
    assert!(refused.starts_with("error: "), "no key votes on: {refused}");
    let proposal = renewal(&mut console, 40);
    assert!(!proposal.contains(&vote), "another key: {proposal}");
    std::fs::write(&file, &proposal).unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(
        console.ask(&format!("change {file}"), 1),
        "error: 0 signatures where 1 are needed",
        "unendorsed"
    );
    let endorsement = console.ask(&format!("endorse {file}"), 1);
    assert!(
        endorsement.starts_with("endorsement 1 ml-dsa-65-ed25519:"),
        "{endorsement}"
    );
    std::fs::write(file, format!("{proposal}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("change {file}"), 1),
        "ok: s40 goes on in epoch 1",
        "made"
    );
    let _committee = ask_for(&mut console, "committees", 2, "s40 epoch 1\nvoter 1");
    assert_eq!(
        console.ask(&format!("endorse {file}"), 1),
        "error: a change to epoch 1 from epoch 1",
        "made already"
    );
    let elsewhere = dir.path().join("elsewhere");
    std::fs::write(&elsewhere, proposal.replace("shard 40", "shard 41")).unwrap();
    assert_eq!(
        console.ask(&format!("endorse {}", elsewhere.display()), 1),
        "error: no replica of s41 here",
        "another shard"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has the registry the node `console` runs keeps record the registration
/// `file`: `why` it does.
fn registered(console: &mut Console, file: &str, why: &str) {
    let said = console.ask(&format!("register {file}"), 1);
    // Which version depends on whether the node pledged its key by then.
    assert!(
        said.starts_with("ok: the registry is at version "),
        "{why}: {said}"
    );
}

/// Admits the operator of the node `console` runs, keeping its keys in
/// `dir`, to the registry s90, and records the node through the
/// registration `file`.
fn enrol(console: &mut Console, dir: &Path, file: &str) {
    let enrolment = enrolment_key_of(dir);
    // Another operator's: the node vouches as a member, and leaves the
    // operator's word to the operator, apart from any node.
    let stranger = operator_of(tempfile::tempdir().unwrap().path());
    let foreign = format!("registry 90\noperator {}\n", stranger.0);
    std::fs::write(file, &foreign).unwrap();
    let countersigned = console.ask(&format!("vouch {file}"), 2);
    assert!(
        countersigned.starts_with("vouch 1 ml-dsa-65-ed25519:"),
        "{countersigned}"
    );
    let stranger_node = format!(
        "registry 90\nnode 2 {enrolment} {} tokyo tokyo-1 8 32 1000\n",
        stranger.1
    );
    std::fs::write(file, &stranger_node).unwrap();
    assert!(
        console
            .ask(&format!("vouch {file}"), 1)
            .starts_with(FOR_THE_OPERATOR),
        "another operator's node, for that operator to sign"
    );

    let (key, _) = operator_of(dir);
    let operator = format!("registry 90\noperator {key}\n");
    std::fs::write(file, &operator).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        format!("error: {file}: no `signature <signature>` line of its operator"),
        "unsigned"
    );
    let printed = console.ask(&format!("vouch {file}"), 2);
    let Some((vouch, statement)) = printed.split_once('\n') else {
        panic!("as a member of the registry, and for the operator: {printed}")
    };
    assert!(vouch.starts_with("vouch 1 ml-dsa-65-ed25519:"), "{vouch}");
    let admitting = operator_signs(dir, statement);
    std::fs::write(file, format!("{operator}{vouch}\n{admitting}\n")).unwrap();
    registered(console, file, "admitted");
    record_node(console, dir, file, (1, &enrolment));
}

/// Records the node `id`, known by the key `enrolment`, in the registry s90
/// through the registration `file`, as one of the operator whose keys `dir`
/// keeps.
fn record_node(console: &mut Console, dir: &Path, file: &str, (id, enrolment): (u64, &str)) {
    let (_, principal) = operator_of(dir);
    let node = format!("registry 90\nnode {id} {enrolment} {principal} tokyo tokyo-1 8 32 1000\n");
    std::fs::write(file, &node).unwrap();
    let signature = operator_signs(dir, &console.ask(&format!("vouch {file}"), 1));
    std::fs::write(file, format!("{node}{signature}\n")).unwrap();
    registered(console, file, "recorded");
}

/// Has the registry's committee, the node `console` runs alone and whose
/// keys `dir` keeps, set what members must meet through the registration
/// `file`, once, and find no member to replace; and has the node's
/// operator say where it listens, with the transport key `transport`.
fn require(console: &mut Console, dir: &Path, file: &str, transport: &str) {
    let requirements = "registry 90\nrequirements 1 16 32 1000 any faults 50 8 3\n";
    std::fs::write(file, requirements).unwrap();
    let vouch = console.ask(&format!("vouch {file}"), 1);
    assert!(vouch.starts_with("vouch 1 ml-dsa-65-ed25519:"), "{vouch}");
    std::fs::write(file, format!("{requirements}{vouch}\n")).unwrap();
    let set = console.ask(&format!("register {file}"), 1);
    assert!(set.starts_with("ok: the registry is at version "), "{set}");
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: the serial is not past 1",
        "once"
    );
    assert_eq!(
        console.ask("replacements 90", 1),
        "none to replace",
        "a node alone keeps its every turn"
    );
    assert_eq!(
        console.ask("replacements 91", 1),
        "error: no replica of s91 here",
        "no registry here"
    );
    assert_eq!(
        console.ask("replace 40", 1),
        "none to replace",
        "s40 reads the registry it follows, and its member keeps its turns"
    );
    assert_eq!(
        console.ask("replace 90", 1),
        "none to replace",
        "the registry follows none, and reads its own keys"
    );
    assert_eq!(
        console.ask("replace 91", 1),
        "error: no replica of s91 here",
        "no shard here"
    );
    let (_, operator) = operator_of(dir);
    let listen = format!("registry 90\nlisten 1 1 127.0.0.1:7001 {transport} {operator}\n");
    std::fs::write(file, &listen).unwrap();
    let signature = operator_signs(dir, &console.ask(&format!("vouch {file}"), 1));
    std::fs::write(file, format!("{listen}{signature}\n")).unwrap();
    let said = console.ask(&format!("register {file}"), 1);
    assert!(
        said.starts_with("ok: the registry is at version "),
        "{said}"
    );
}

/// Has the operator of the node `console` runs, keeping its keys in
/// `dir`, claim space 5 in the registry s90, and s40 take its word,
/// through the registration `file`.
fn take_word(console: &mut Console, dir: &Path, file: &str) {
    let (_, operator) = operator_of(dir);
    let claim = format!("registry 90\nspace 5 logs {operator}\n");
    std::fs::write(file, &claim).unwrap();
    let signature = operator_signs(dir, &console.ask(&format!("vouch {file}"), 1));
    std::fs::write(file, format!("{claim}{signature}\n")).unwrap();
    registered(console, file, "claimed");
    let leave = format!("registry 90\nshard 40\nleave 5 {operator}\n");
    std::fs::write(file, &leave).unwrap();
    let printed = console.ask(&format!("vouch {file}"), 2);
    let Some((endorsement, statement)) = printed.split_once('\n') else {
        panic!("as a member of the ledger, and for the space's operator: {printed}")
    };
    assert!(
        endorsement.starts_with("endorsement 1 ml-dsa-65-ed25519:"),
        "{endorsement}"
    );
    let leaving = operator_signs(dir, statement);
    std::fs::write(file, format!("{leave}{endorsement}\n{leaving}\n")).unwrap();
    registered(console, file, "left");
}

/// Has the operator of the node `console` runs, keeping its keys in
/// `dir`, say in the registry s90 where its region meta listens, its
/// node alone, through the registration `file`.
fn locate(console: &mut Console, dir: &Path, file: &str, transport: &str) {
    let (_, operator) = operator_of(dir);
    let region = format!("registry 90\nregion {operator} 1\nentry 1 127.0.0.1:1 {transport}\n");
    std::fs::write(file, &region).unwrap();
    let signature = operator_signs(dir, &console.ask(&format!("vouch {file}"), 1));
    std::fs::write(file, format!("{region}{signature}\n")).unwrap();
    let register = format!("register {file}");
    let located = console.ask(&register, 1);
    assert!(
        located.starts_with("ok: the registry is at version "),
        "{located}"
    );
    assert_eq!(
        console.ask(&register, 1),
        "error: the serial is not past 1",
        "once"
    );
}

/// Finds the space `logs`, which the operator of the node `console`
/// runs, keeping its keys in `dir`, claimed, as a client that starts from
/// the charter `registry` does: before and after the operator says where
/// its region meta listens, through the registration `file`.
fn find_logs(console: &mut Console, dir: &Path, file: &str, transport: &str, registry: &str) {
    let (_, caller) = operator_of(dir);
    let find = format!("find {registry} logs");
    assert_eq!(
        console.ask(&find, 1),
        format!("logs is sp5, run by {caller}, who has not said where its region meta listens"),
        "before its operator said"
    );
    locate(console, dir, file, transport);
    assert_eq!(
        console.ask(&find, 1),
        format!("logs is sp5, run by {caller} with region meta 1@127.0.0.1:1"),
        "once its operator said"
    );
    assert_eq!(
        console.ask(&format!("find {registry} nowhere"), 1),
        "no space is named nowhere",
        "no name"
    );
}

/// Amends the terms of s40, which the node `console` runs with its
/// files in `dir`, to `amendment`, the terms of `serial`.
fn amend(console: &mut Console, dir: &Path, serial: u64, amendment: &str) {
    let file = dir.join("amendment");
    let amendment = format!("shard 40\nserial {serial}\n{amendment}\n");
    std::fs::write(&file, &amendment).unwrap();
    let file = file.to_str().unwrap();
    let endorsement = console.ask(&format!("consent {file}"), 1);
    std::fs::write(file, format!("{amendment}{endorsement}\n")).unwrap();
    let next = serial.checked_add(1).unwrap();
    assert_eq!(
        console.ask(&format!("amend {file}"), 1),
        format!("ok: s40 is on terms {next}"),
        "{amendment}"
    );
}

/// What `console` shows for `command`, `lines` long, once it is `done`,
/// or after [`LONG`] rounds of `chores`.
fn awaited(
    console: &mut Console,
    chores: &str,
    (command, lines): (&str, usize),
    done: impl Fn(&str) -> bool,
) -> String {
    let mut shown = String::new();
    let _done = console.rounds_until(chores, |console| {
        shown = console.ask(command, lines);
        done(&shown)
    });
    shown
}

/// Has s40, which the node `console` runs with its files in `dir`,
/// believe the registry s90 and follow it.
fn follow(console: &mut Console, dir: &Path) {
    assert_eq!(
        console.ask("list 40", 1),
        "error: s40 follows no registry",
        "not yet"
    );
    assert_eq!(
        console.ask("replace 40", 1),
        "error: s40 follows no registry",
        "and keeps none that records it"
    );
    let vouchers = console.ask("vouchers", 4);
    let peer = vouchers
        .lines()
        .skip_while(|line| !line.starts_with("peer 90 "))
        .collect::<Vec<_>>()
        .join("\n");
    amend(console, dir, 0, &peer);
    amend(console, dir, 1, "follow 90");
    // The node offers the listing on its own, now and then.
    // The version counts the key the node pledged, once, by itself.
    let followed =
        "s40 terms 2: proven, peer s40, peer s90, mix sp5, follow s90 at 7\ns90 terms 0: proven";
    let terms = awaited(console, "follow", ("terms", 2), |terms| terms == followed);
    assert_eq!(terms, followed, "whom the registry lists");
    assert_eq!(
        console.ask("list 40", 1),
        "error: no member of s90 proves a version later than s40 follows",
        "once"
    );
}

/// Checks that the node `console` runs, a member of the ledger, does not
/// endorse `charter`, which seats it there under another key, as the
/// registration `file`.
fn vouches_for_no_other(console: &mut Console, file: &str, charter: &str) {
    std::fs::write(file, charter).unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: the first committee of s40 is another, or its members vote with other keys",
        "not the charter it runs by"
    );
    // As a member of the registry, it still vouches.
    let _vouch = console.read(1);
}

#[test]
fn the_registry_records_the_shards_its_committee_vouches_for() {
    let dir = tempfile::tempdir().unwrap();
    let transport = key_of(dir.path());
    // Where the node listens, as the charters say, so that a client
    // that starts from the registry's charter reaches it.
    let listen = own_addr();
    let vote = vote_key_of(dir.path(), 40);
    let member = alone(dir.path(), 40, &listen);
    let seat = alone(dir.path(), 90, &listen);
    let (registry, ledger) = (dir.path().join("registry"), dir.path().join("ledger"));
    std::fs::write(&registry, format!("shard 90\nregistry\n{seat}")).unwrap();
    std::fs::write(&ledger, format!("shard 40\n{member}")).unwrap();
    let (registry, ledger) = (registry.to_str().unwrap(), ledger.to_str().unwrap());
    let args = [
        "--id", "1", "--listen", &listen, "--bft", registry, "--bft", ledger,
    ];
    let mut console = Console::start(&args, dir.path());
    assert_eq!(console.ask("registry 90", 1), "none recorded", "empty");
    assert_eq!(
        console.ask("registry 40", 1),
        "none recorded",
        "a shard of data records nothing"
    );

    let file = dir.path().join("registration");
    let file = file.to_str().unwrap();
    enrol(&mut console, dir.path(), file);

    // The ledger's charter, as a registration.
    let charter = format!("registry 90\nshard 40\n{member}");
    std::fs::write(file, &charter).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: the meta shard's committee does not consent: \
         0 signatures where 1 are needed",
        "unsigned"
    );
    let other = charter.replace(&vote, &enrolment_key_of(dir.path()));
    vouches_for_no_other(&mut console, file, &other);
    std::fs::write(file, &charter).unwrap();
    let vouched = console.ask(&format!("vouch {file}"), 2);
    let lines: Vec<&str> = vouched.lines().collect();
    assert!(
        lines[0].starts_with("endorsement 1 ml-dsa-65-ed25519:")
            && lines[1].starts_with("vouch 1 ml-dsa-65-ed25519:"),
        "as a member of both committees: {vouched}"
    );
    std::fs::write(file, format!("{charter}{vouched}\n")).unwrap();
    registered(&mut console, file, "recorded");
    let recorded = console.ask("registry 90", 2);
    assert!(
        recorded.starts_with("s40 epoch 0 domain ")
            && recorded.contains(&format!(" members 1@{listen}\ns90 epoch 0 domain ")),
        "the ledger, then the registry's own first committee: {recorded}"
    );
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: s40 is chartered already",
        "once"
    );

    // The ledger's committee changes, and the registry records it.
    let proposal = dir.path().join("proposal");
    let change = renewal(&mut console, 40);
    std::fs::write(&proposal, &change).unwrap();
    let proposal = proposal.to_str().unwrap();
    let endorsement = console.ask(&format!("endorse {proposal}"), 1);
    std::fs::write(proposal, format!("{change}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("change {proposal}"), 1),
        "ok: s40 goes on in epoch 1",
        "changed"
    );
    // The node, a member of the registry's committee, records it on its
    // own, now and then.
    let changed = awaited(&mut console, "endorse", ("registry 90", 2), |shown| {
        shown.starts_with("s40 epoch 1 domain ")
    });
    assert!(changed.starts_with("s40 epoch 1 domain "), "{changed}");
    std::fs::write(file, format!("registry 90\n{change}{endorsement}\n")).unwrap();
    let refused = console.ask(&format!("register {file}"), 1);
    assert!(
        refused.ends_with("a registration charters a shard in `epoch 0`, not in epoch 1"),
        "on no one's word but the members': {refused}"
    );
    take_word(&mut console, dir.path(), file);
    follow(&mut console, dir.path());
    find_logs(&mut console, dir.path(), file, &transport, registry);
    require(&mut console, dir.path(), file, &transport);
    std::fs::write(file, format!("registry 91\nshard 41\n{member}")).unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: this node signs none of it",
        "no replica of either"
    );
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: no replica of s91 here",
        "nowhere to submit"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_shard_follows_a_registry_that_only_other_nodes_keep() {
    let [one, two] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let [mut registry, mut ledger] = apart(
        (one.path(), 90, "registry"),
        (two.path(), 40, "space 7 ledger"),
    );
    let file = one.path().join("registration");
    let file = file.to_str().unwrap();
    enrol(&mut registry, one.path(), file);
    let enrolment = enrolment_key_of(two.path());
    record_node(&mut registry, one.path(), file, (2, &enrolment));

    // Each node vouches for the ledger's charter as the one member it is.
    let charter = std::fs::read_to_string(two.path().join("charter")).unwrap();
    let registration = format!("registry 90\n{charter}");
    std::fs::write(file, &registration).unwrap();
    let vouched = [&mut ledger, &mut registry].map(|node| node.ask(&format!("vouch {file}"), 1));
    std::fs::write(file, format!("{registration}{}\n", vouched.join("\n"))).unwrap();
    registered(&mut registry, file, "the ledger");

    let vouchers = registry.ask("vouchers", 2);
    amend(&mut ledger, two.path(), 0, &vouchers);
    amend(&mut ledger, two.path(), 1, "follow 90");
    let follows = |terms: &str| terms.contains(", follow s90 at ") && !terms.ends_with(" at 0");
    let terms = awaited(&mut ledger, "follow", ("terms", 1), follows);
    assert!(follows(&terms), "{terms}");
    assert_eq!(ledger.ask("replace 40", 1), "none to replace", "read");
    assert_eq!(ledger.ask("divide 40", 1), "none to split", "read too");
    for console in [registry, ledger] {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

#[test]
fn a_client_finds_a_bft_space_by_name_in_the_registry() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let client_key = key_of(client_dir.path());
    // Where the node listens, as the charters say: a client that starts
    // from the registry's charter reaches it there.
    let listen = own_addr();
    let member = alone(dir.path(), 40, &listen);
    let seat = alone(dir.path(), 90, &listen);
    let (registry, ledger) = (dir.path().join("registry"), dir.path().join("ledger"));
    std::fs::write(&registry, format!("shard 90\nregistry\n{seat}")).unwrap();
    let charter = format!("shard 40\nspace 7 ledger\n{member}");
    std::fs::write(&ledger, &charter).unwrap();
    let (registry, ledger) = (registry.to_str().unwrap(), ledger.to_str().unwrap());
    let node = [
        "--id",
        "1",
        "--listen",
        &listen,
        "--client",
        &client_key,
        "--bft",
        registry,
        "--bft",
        ledger,
    ];
    let mut console = Console::start(&node, dir.path());
    let client_dir = client_dir.path().to_str().unwrap();
    let in_ledger = |args: &[&str]| {
        let common = [
            "--dir",
            client_dir,
            "--charter",
            registry,
            "--space",
            "ledger",
        ];
        client(&[common.as_slice(), args].concat())
    };
    let (unnamed, why) = in_ledger(&["get", "a"]);
    assert!(!unnamed, "not recorded yet: {why}");
    assert!(why.contains("no space ledger"), "{why}");

    let file = dir.path().join("registration");
    let file = file.to_str().unwrap();
    enrol(&mut console, dir.path(), file);
    enter(&mut console, file, &charter);

    let wrote = in_ledger(&["put", "a", "found"]);
    assert!(wrote.1.starts_with("committed at"), "{wrote:?}");
    let (read, shown) = in_ledger(&["get", "a"]);
    assert!(read, "reads: {shown}");
    assert_eq!(shown.lines().next(), Some("a = found"), "{shown}");
    let turns = console.ask("turns", 2);
    assert!(
        turns.lines().all(|line| line.contains(" 1 missed 0 of ")),
        "the one member keeps its turns: {turns}"
    );
    let tail = in_ledger(&["put", "z", "too"]);
    assert!(tail.1.starts_with("committed at"), "{tail:?}");
    split_ledger(&mut console, dir.path(), (file, "z"));
    // A client finds both halves by the splits the registry records, and
    // reads each key where it now lives.
    for (key, value) in [("a", "found"), ("z", "too")] {
        let (held, told) = in_ledger(&["get", key]);
        assert!(held, "reads {key}: {told}");
        assert_eq!(
            told.lines().next(),
            Some(format!("{key} = {value}").as_str()),
            "{told}"
        );
    }
    hand_ledger_over(&mut console);
    for (key, value) in [("a", "found"), ("z", "too")] {
        let (held, told) = in_ledger(&["get", key]);
        assert!(held, "reads {key} once handed over: {told}");
        assert!(told.starts_with(&format!("{key} = {value}\n")), "{told}");
    }
    let found = console.ask(&format!("find {registry} ledger"), 1);
    assert!(
        found.starts_with("ledger is sp7, kept by s40 in epoch 0 with members ")
            && found.contains("; s91 in epoch 0 with members "),
        "{found}"
    );
    renew_ledger(&mut console, dir.path(), file);
    let (held, told) = in_ledger(&["get", "a"]);
    assert!(held && told.starts_with("a = found\n"), "{told}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has the registry s90, which the node `console` runs alone and whose
/// operator it admitted already, record the shard of `charter`, which the
/// node runs alone too, through the registration `file`.
fn enter(console: &mut Console, file: &str, charter: &str) {
    let registration = format!("registry 90\n{charter}");
    std::fs::write(file, &registration).unwrap();
    let vouched = console.ask(&format!("vouch {file}"), 2);
    std::fs::write(file, format!("{registration}{vouched}\n")).unwrap();
    registered(console, file, "the ledger chartered, with its name");
}

/// Two nodes, 1 and 2, with their files in `one` and `two`, that each keep
/// a shard alone, under a charter of the lines given. Each knows of the
/// other's by its charter, and lets that node in as a client.
fn apart(one: (&Path, u64, &str), two: (&Path, u64, &str)) -> [Console; 2] {
    let [first, second] = [(); 2].map(|()| own_addr());
    let charter = |(dir, shard, lines): (&Path, u64, &str), listen: &str, id| {
        let member = member_line(dir, shard, listen, (id, "alice"));
        let file = dir.join("charter");
        std::fs::write(&file, format!("shard {shard}\n{lines}\n{member}")).unwrap();
        file.to_str().unwrap().to_owned()
    };
    let (own, other) = (charter(one, &first, 1), charter(two, &second, 2));
    let start = |id, listen: &str, dir: &Path, (keeps, knows): (&str, &str), peer: &Path| {
        let serving = ["--id", id, "--listen", listen, "--bft", keeps];
        let knowing = ["--charter", knows, "--client", &key_of(peer)];
        Console::start(&[&serving[..], &knowing].concat(), dir)
    };
    [
        start("1", &first, one.0, (&own, &other), two.0),
        start("2", &second, two.0, (&other, &own), one.0),
    ]
}

/// Waits until the terms of `shards` of the three BFT shards the node
/// `console` runs let a handover pass.
fn conveying(console: &mut Console, shards: usize) {
    let count = |terms: &str| terms.matches(", convey ").count();
    let shown = awaited(console, "endorse follow", ("terms", 3), |terms| {
        count(terms) == shards
    });
    assert_eq!(count(&shown), shards, "{shown}");
}

//= docs/bft.md#read-and-write
//# Without a charter, reads and writes of the space fail.
#[test]
fn a_charter_makes_a_bft_space_clients_are_routed_to() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let client_key = key_of(client_dir.path());
    // Where the node listens, as the charter says: no client asks a region
    // meta where a member does.
    let listen = own_addr();
    let charter = dir.path().join("charter");
    std::fs::write(
        &charter,
        format!(
            "shard 40\nspace 7 ledger\n{}",
            alone(dir.path(), 40, &listen)
        ),
    )
    .unwrap();
    let charter = charter.to_str().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            &listen,
            "--client",
            &client_key,
            "--bft",
            charter,
            "--found",
        ],
        dir.path(),
    );
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    assert_eq!(
        console.ask("space audit bft", 1),
        "error: a bft space is made by its committee's charter: `space <id> <name>`",
        "not from the console"
    );
    // The meta shard and the first, each with its one voter.
    let members = console.ask("members", 4);
    let addr = members
        .lines()
        .nth(1)
        .and_then(|voter| voter.split_whitespace().nth(2))
        .unwrap_or_else(|| panic!("an address: {members}"))
        .to_owned();
    let node_key = key_of(dir.path());
    let peer = format!("1={addr},{node_key}");
    let client_dir = client_dir.path().to_str().unwrap();
    let common = [
        "--dir",
        client_dir,
        "--peer",
        &peer,
        "--charter",
        charter,
        "--space",
        "ledger",
    ];
    let ledger = |args: &[&str]| client(&[common.as_slice(), args].concat());
    // The node records the space in the meta shard once it leads it.
    console.after("record");
    let uncharted = ["--dir", client_dir, "--peer", &peer, "--space", "ledger"];
    for asked in [&["get", "a"][..], &["put", "a", "unchartered"]] {
        let (believed, why) = client(&[uncharted.as_slice(), asked].concat());
        assert!(!believed, "on a region meta's word alone: {why}");
        assert_eq!(
            why,
            "oleaph: ledger is a byzantine fault tolerant space: name its charter with --charter"
        );
    }
    let wrote = ledger(&["put", "a", "chartered"]);
    assert!(wrote.1.starts_with("committed at"), "{wrote:?}");
    let (read, shown) = ledger(&["get", "a"]);
    assert!(read, "reads: {shown}");
    assert_eq!(shown.lines().next(), Some("a = chartered"), "{shown}");
    assert_eq!(console.ask("get a", 1), "plain", "apart from the default");
    let joins = &common[..common.len() - 2];
    let (mut gateway, serves) = redis(joins, "ledger");
    drop(redis::hears_of_changes(&serves));
    gateway.kill().unwrap();
    let _status = gateway.wait().unwrap();
    daemon::no_daemon_in(&common, dir.path());
    assert_eq!(
        console.ask("spaces", 2),
        "default sp0 cft sync checksummed\nledger sp7 bft sync signed",
        "listed"
    );
    assert!(console.ask("operator", 1).starts_with("ok: "), "claimed");
    assert_eq!(
        console.ask("move ledger a.. to pages", 1),
        "error: sp7 bft is not crash fault tolerant: its committee keeps its keys",
        "not out of one"
    );

    mixing_needs_leave(&mut console, dir.path(), client_dir, (&peer, charter));
    moves_into_ledger(&mut console, dir.path(), client_dir, (&peer, charter));
    assert!(console.quit().is_empty(), "nothing more");
}

/// The region's operator moves a span of the default space's keys
/// into the BFT `ledger` from the console: it is recorded and stops while
/// the ledger's terms do not feed the operator, and lands and leaves the
/// default once they do.
fn moves_into_ledger(
    console: &mut Console,
    dir: &Path,
    client_dir: &str,
    (peer, charter): (&str, &str),
) {
    assert!(
        console.ask("put m moved", 1).starts_with("ok at"),
        "written"
    );
    assert_eq!(
        console.ask("move default k..n into ledger", 1),
        "error: move 0: default k..n to space ledger, recorded, \
         but stopped: the shard refused the import: Unfed",
        "not fed yet"
    );
    assert_eq!(console.ask("get m", 1), "moved", "left where it was");
    let operator = principal_of(dir);
    amend(console, dir, 1, &format!("feed {operator} 0 k..n"));
    let carried = console.ask("move default k..n into ledger", 1);
    assert!(
        carried
            .starts_with("ok: move 1: default k..n to space ledger, recorded; moved, landed at "),
        "{carried}"
    );
    let moves = console.ask("moves", 3);
    let stages: Vec<&str> = moves.lines().skip(1).collect();
    assert!(
        stages
            .first()
            .is_some_and(|line| line.ends_with(": stopped")),
        "{moves}"
    );
    assert!(
        stages
            .get(1)
            .is_some_and(|line| line.contains(": moved, landed at ")),
        "{moves}"
    );
    let (read, shown) = client(&[
        "--dir",
        client_dir,
        "--peer",
        peer,
        "--charter",
        charter,
        "--space",
        "ledger",
        "get",
        "m",
    ]);
    assert!(read, "reads: {shown}");
    assert_eq!(shown.lines().next(), Some("m = moved"), "{shown}");
    let (left, gone) = client(&["--dir", client_dir, "--peer", peer, "get", "m"]);
    assert!(left, "reads: {gone}");
    assert_eq!(gone.lines().next(), Some("m = (none)"), "{gone}");
}

/// One transaction across the default space and the BFT `ledger`
/// commits only once the console gives them leave to mix, and the
/// ledger's committee amends its terms to take the default's word.
fn mixing_needs_leave(
    console: &mut Console,
    dir: &Path,
    client_dir: &str,
    (peer, charter): (&str, &str),
) {
    let default = |args: &[&str]| {
        let common = ["--dir", client_dir, "--peer", peer, "--charter", charter];
        client(&[common.as_slice(), args].concat())
    };
    let both = ["put", "x", "1", "put", "y", "2", "in", "ledger"];
    let (unmixed, refusal) = default(&both);
    assert!(!unmixed, "refused");
    assert!(
        refusal.contains("not given leave to mix"),
        "says why: {refusal}"
    );
    assert_eq!(
        console.ask("mix default ledger", 1),
        "ok: default and ledger may share a transaction, as sp0+sp7; \
         amend the bft side's terms with `mix 0`",
        "leave"
    );
    assert_eq!(console.ask("terms", 1), "s40 terms 0: proven", "proven");
    let file = dir.join("amendment");
    let amendment = "# take the default space's word\nshard 40\nserial 0\nmix 0\n";
    std::fs::write(&file, amendment).unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(
        console.ask(&format!("amend {file}"), 1),
        "error: 0 signatures where 1 are needed",
        "unendorsed"
    );
    let endorsement = console.ask(&format!("consent {file}"), 1);
    assert!(
        endorsement.starts_with("endorsement 1 ml-dsa-65-ed25519:"),
        "{endorsement}"
    );
    std::fs::write(file, format!("{amendment}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("amend {file}"), 1),
        "ok: s40 is on terms 1",
        "amended"
    );
    assert_eq!(
        console.ask("terms", 1),
        "s40 terms 1: proven, mix sp0",
        "takes the default's word"
    );
    let (mixed, said) = default(&both);
    assert!(mixed && said.starts_with("committed at"), "commits: {said}");
    let (read, shown) = default(&["get", "x", "get", "y", "in", "ledger"]);
    assert!(read, "reads: {shown}");
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(
        lines.get(..2),
        Some(["x = 1", "y = 2"].as_slice()),
        "{shown}"
    );
    assert_eq!(
        console.ask("spaces", 3),
        "default sp0 cft sync checksummed\nledger sp7 bft sync signed\nmix sp0+sp7",
        "and the pair"
    );
}
