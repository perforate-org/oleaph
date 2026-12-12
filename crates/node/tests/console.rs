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
use std::time::{Duration, Instant};

const OLEAPH: &str = env!("CARGO_BIN_EXE_oleaph");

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
        first.starts_with("ed25519:"),
        "names its algorithm: {first:?}"
    );
    assert_eq!(first.trim().len(), 8 + 64, "and 64 hex digits: {first:?}");
    assert_eq!(key(), first, "stable");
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
        let mut node = Command::new(OLEAPH)
            .arg("run")
            .args(args)
            .arg("--dir")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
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
}

/// Asks `line` until it is answered `ok at`, for at most 20 seconds,
/// failing with `never` after.
fn until_ok(ask: &mut impl FnMut(&str, usize) -> String, line: &str, never: &str) {
    let started = Instant::now();
    loop {
        let answer = ask(line, 1);
        if answer.starts_with("ok at") {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{never}: {answer}"
        );
        std::thread::sleep(Duration::from_millis(50));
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
    let started = Instant::now();
    until_ok(&mut ask, "put greeting hello", "never became the leader");
    assert_eq!(ask("get greeting", 1), "hello", "read back");
    assert_eq!(ask("get missing", 1), "(none)", "absent");
    // The meta shard elects its own leader.
    let mut shards = ask("shards", 1);
    while shards.starts_with("error") && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
        shards = ask("shards", 1);
    }
    assert_eq!(shards, "s1 [, ..) at e0 in ns0 on n1", "one shard");
    let members = ask("members", 4);
    assert!(
        members.starts_with("s0 [, ..) at e0 in ns0\nvoter 1 127.0.0.1:"),
        "the meta shard: {members}"
    );
    assert!(
        members.contains("\ns1 [, ..) at e0 in ns0\nvoter 1 127.0.0.1:"),
        "the first shard: {members}"
    );
    assert!(
        ask("promote 7", 1).starts_with("error on s0: n7 cannot vote yet"),
        "a stranger cannot be promoted"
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
        "ok: s1 [, m) at e1 in ns0 | s2 [m, ..) at e1 in ns0",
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
        "s1 [, m) at e1 in ns0 on n1\ns2 [m, ..) at e1 in ns0 on n1",
        "the registry records both halves"
    );
    assert_eq!(
        ask("namespace payments cft", 1),
        "ok: payments starts as s3 [, ..) at e0 in ns1",
        "a namespace of its own"
    );
    assert_eq!(
        ask("namespace payments cft", 1),
        "error: there is a namespace of that name already: ns1 cft",
        "a name once"
    );
    until_ok(
        &mut ask,
        "put melon red in payments",
        "the namespace's shard never elected a leader",
    );
    assert_eq!(ask("get melon in payments", 1), "red", "its own value");
    assert_eq!(ask("get melon", 1), "green", "the default's, apart");
    assert_eq!(
        ask("get melon in ledger", 1),
        "error: there is no namespace ledger",
        "no such namespace"
    );
    payments_settings(&mut console, dir.path());
    operator_moves_keys(&mut console, dir.path());
    assert!(console.quit().is_empty(), "says nothing after quit");
}

/// The operator sets how the namespace payments, in the cluster in
/// `dir`, keeps its writes and protects its logs.
fn payments_settings(console: &mut Console, dir: &Path) {
    let mut ask = |line: &str, lines: usize| console.ask(line, lines);
    assert_eq!(
        ask("durability payments interval 50", 1),
        "ok: ns1 cft keeps writes interval 50ms, on each node within 5s",
        "synced every so often"
    );
    assert_eq!(
        ask("durability ledger sync", 1),
        "error: there is no namespace ledger",
        "no such namespace"
    );
    assert!(
        ask("durability payments never", 1).starts_with("commands:"),
        "no such durability"
    );
    assert_eq!(
        ask("protection payments signed", 1),
        "ok: ns1 cft keeps its logs signed, on each node within 5s",
        "signed logs"
    );
    assert_eq!(signed_segments(dir), 0, "every log checksummed");
    let signing = Instant::now();
    while signed_segments(dir) == 0 {
        assert!(
            signing.elapsed() < Duration::from_secs(20),
            "the namespace's replica never signed its log"
        );
        assert!(
            ask("put melon red in payments", 1).starts_with("ok at"),
            "a write"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        ask("protection ledger signed", 1),
        "error: there is no namespace ledger",
        "no such namespace"
    );
    assert!(
        ask("protection payments sealed", 1).starts_with("commands:"),
        "no such protection"
    );
    assert_eq!(
        ask("namespaces", 2),
        "default ns0 cft sync checksummed\npayments ns1 cft interval 50ms signed",
        "both namespaces"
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
    // The node gives the namespace's replica pages to keep the span in,
    // and it reads as it did.
    let pages = dir.join("shards").join("3").join("pages");
    let started = Instant::now();
    while !pages.is_dir() && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(pages.is_dir(), "the replica keeps the span in pages");
    assert_eq!(
        console.ask("get melon in payments", 1),
        "red",
        "read as before"
    );
    // The meta shard's replica keeps its keys in memory, whatever the
    // default namespace's moves say.
    assert_eq!(
        console.ask("move default n.. to pages", 1),
        "ok: move 1: default n.. to pages, recorded",
        "the default namespace's keys"
    );
    let shards = dir.join("shards");
    let placing = Instant::now();
    while !shards.join("2").join("pages").is_dir() && placing.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        shards.join("2").join("pages").is_dir(),
        "the default's second shard"
    );
    assert!(
        !shards.join("0").join("pages").exists(),
        "not the meta shard"
    );
    assert_eq!(console.ask("get melon", 1), "green", "read as before");
    assert_eq!(
        console.ask("move payments m.. into ledger", 1),
        "error: there is no namespace ledger",
        "into a namespace there is"
    );
    assert_eq!(
        console.ask("move payments m.. into default", 1),
        "error: ns0 cft is not byzantine fault tolerant: moves go into a bft one",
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
/// namespace: each round writes what changed, and carries deletes; once
/// stopped, a flush runs no more.
fn operator_flushes_keys(console: &mut Console) {
    assert_eq!(
        console.ask("move payments a..m flush payments", 1),
        "error: a flush writes into another namespace",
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
    // A flush that runs on its own once its namespace holds more than a
    // byte, on the node that leads the shard where its span starts; and
    // one whose namespace never holds that much.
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
    let flushed_twice = |listed: &str| {
        listed
            .lines()
            .any(|line| line.starts_with("move 3:") && line.ends_with(", flushed 2 times"))
    };
    let started = Instant::now();
    let mut listed = console.ask("moves", 6);
    while !flushed_twice(&listed) && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
        listed = console.ask("moves", 6);
    }
    assert!(flushed_twice(&listed), "{listed}");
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
    let mut console = Console::start(&["--id", "2", "--listen", "127.0.0.1:0"], dir.path());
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
    let output = Command::new(OLEAPH)
        .arg("client")
        .args(args)
        .output()
        .unwrap();
    let mut shown = String::from_utf8(output.stdout).unwrap();
    shown.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.success(), shown.trim().to_owned())
}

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
    let started = Instant::now();
    while !console.ask("put a 0", 1).starts_with("ok at") {
        assert!(started.elapsed() < Duration::from_secs(20), "no leader");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut split = console.ask("split m", 1);
    while !split.starts_with("ok") {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no split: {split}"
        );
        std::thread::sleep(Duration::from_millis(50));
        split = console.ask("split m", 1);
    }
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
    let mut wrote = client(&[
        "--dir", dir, "--peer", &peer, "put", "a", "1", "put", "z", "2",
    ]);
    while !wrote.1.starts_with("committed at") {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no commit: {wrote:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
        wrote = client(&[
            "--dir", dir, "--peer", &peer, "put", "a", "1", "put", "z", "2",
        ]);
    }
    assert!(wrote.0, "succeeds");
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
    assert_eq!(said, "oleaph: no node answered", "and is told so");
    redis_clients_read_and_write(dir, &peer);
    // The node reaps the value that expired now and then on its own, so
    // this pass may find it gone already; the next finds nothing.
    std::thread::sleep(Duration::from_millis(5));
    let reaped = console.ask("reap", 1);
    assert!(
        ["ok: reaped 0", "ok: reaped 1"].contains(&reaped.as_str()),
        "{reaped}"
    );
    assert_eq!(console.ask("reap", 1), "ok: reaped 0", "reaped");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Serves the default namespace to Redis clients through `oleaph redis`
/// with the client key in `dir`, and talks RESP to it.
fn redis_clients_read_and_write(dir: &str, peer: &str) {
    let mut gateway = Command::new(OLEAPH)
        .args([
            "redis",
            "--dir",
            dir,
            "--peer",
            peer,
            "--listen",
            "127.0.0.1:0",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    let _read = BufReader::new(gateway.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let addr = ready
        .trim()
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {ready:?}"))
        .to_owned();
    // `a` was written as a plain key, not as a Redis key: Redis clients
    // do not see it.
    talk(
        &addr,
        concat!(
            "GET a\r\nSET r v\r\nGET r\r\nSET e v PX 1\r\nPTTL r\r\nHSET h f x\r\nHGETALL h\r\n",
            "ZADD z 2 a 1 b\r\nZREVRANGE z 0 0\r\nZRANK z a\r\n",
        ),
        concat!(
            "$-1\r\n+OK\r\n$1\r\nv\r\n+OK\r\n:-1\r\n:1\r\n*2\r\n$1\r\nf\r\n$1\r\nx\r\n",
            ":2\r\n*1\r\n$1\r\na\r\n:1\r\n",
        ),
    );
    gateway.kill().unwrap();
    let _status = gateway.wait().unwrap();
}

/// Sends `asked` to the Redis server at `addr`, and checks that it answers
/// `expected`.
fn talk(addr: &str, asked: &str, expected: &str) {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    stream.write_all(asked.as_bytes()).unwrap();
    let mut answered = Vec::new();
    let mut buffer = [0_u8; 64];
    while answered.len() < expected.len() {
        let length = std::io::Read::read(&mut stream, &mut buffer).unwrap();
        assert!(length > 0, "closed early: {answered:?}");
        answered.extend_from_slice(buffer.get(..length).unwrap());
    }
    assert_eq!(String::from_utf8(answered).unwrap(), expected, "answered");
}

#[test]
fn a_node_serves_redis_clients_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let serving = console.read(1);
    let addr = serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned();
    let addr = addr.as_str();
    // The meta shard records where it serves them, once it has a leader.
    drop(ask_until(
        &mut console,
        "gateways",
        1,
        &format!("n1 {addr}"),
    ));
    // It answers once the cluster has a leader and names the namespace.
    talk(
        addr,
        concat!(
            "SET k v\r\nGET k\r\nINCR n\r\nMGET k n\r\nHSET h f x\r\nHGETALL h\r\n",
            "ZADD z 2 a 1 b\r\nZRANGE z 0 -1 WITHSCORES\r\nZCOUNT z (1 +inf\r\n",
        ),
        concat!(
            "+OK\r\n$1\r\nv\r\n:1\r\n*2\r\n$1\r\nv\r\n$1\r\n1\r\n:1\r\n*2\r\n$1\r\nf\r\n$1\r\nx\r\n",
            ":2\r\n*4\r\n$1\r\nb\r\n$1\r\n1\r\n$1\r\na\r\n$1\r\n2\r\n:1\r\n",
        ),
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_serves_redis_clients_as_a_node_of_a_redis_cluster() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--redis-cluster",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let serving = console.read(1);
    let addr = serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned();
    let addr = addr.as_str();
    drop(ask_until(
        &mut console,
        "gateways",
        1,
        &format!("n1 {addr}"),
    ));
    // `foo` and `bar` fall in different slots; the node owns them all.
    let port: u32 = addr.rsplit(':').next().unwrap().parse().unwrap();
    let nodes = format!(
        "{:040x} {addr}@{} myself,master - 0 0 1 connected 0-16383\n",
        1,
        port + 10_000
    );
    talk(
        addr,
        "CLUSTER KEYSLOT foo\r\nSET foo 1\r\nGET foo\r\nMGET foo bar\r\nCLUSTER NODES\r\n",
        &format!(
            ":12182\r\n+OK\r\n$1\r\n1\r\n-CROSSSLOT Keys in request don't hash to the same slot\r\n${}\r\n{nodes}\r\n",
            nodes.len()
        ),
    );
    // The node counts what each shard it holds answers.
    let load = console.ask("load", 2);
    assert!(load.starts_with("s0 "), "{load}");
    assert!(load.contains("\ns1 "), "{load}");
    assert!(load.contains(" reads/s, "), "{load}");
    assert!(load.contains("; no even split"), "{load}");
    // The shard splits where a slot begins; the node leads both halves.
    let split = console.ask("split slot 5461", 1);
    assert!(split.starts_with("ok: s1 "), "{split}");
    assert!(split.contains("| s"), "{split}");
    let past = console.ask("split slot 16384", 1);
    assert!(past.starts_with("commands:"), "no such slot: {past}");
    assert!(console.quit().is_empty(), "nothing more");
}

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
    let started = Instant::now();
    let value = "v".repeat(100);
    for key in ["a", "b", "c", "d", "e", "f"] {
        let mut answer = console.ask(&format!("put {key} {value}"), 1);
        while !answer.starts_with("ok at") {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no leader: {answer}"
            );
            std::thread::sleep(Duration::from_millis(50));
            answer = console.ask(&format!("put {key} {value}"), 1);
        }
    }
    // Six keys of about 120 bytes: the node splits at the middle, d, on its
    // next check, and the halves are under the ceiling.
    loop {
        let shards = console.ask("shards", 1);
        if shards.starts_with("s1 [, d) at e1 in ns0") {
            assert_eq!(console.read(1), "s2 [d, ..) at e1 in ns0 on n1", "{shards}");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(40),
            "never split: {shards}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// Asks `line` until the answer starts with `expected`, for up to 20
/// seconds: until a shard elects its leader, say. Returns the answer.
fn ask_until(console: &mut Console, line: &str, lines: usize, expected: &str) -> String {
    let started = Instant::now();
    loop {
        let answer = console.ask(line, lines);
        if answer.starts_with(expected) {
            return answer;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{line}: {answer}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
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
    drop(ask_until(&mut first, "put apple red", 1, "ok at"));
    drop(ask_until(&mut first, "split m", 1, "ok"));
    drop(ask_until(&mut first, "put melon green", 1, "ok at"));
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
    assert_eq!(ask_until(&mut second, "get apple", 1, "red"), "red", "left");
    assert_eq!(
        ask_until(&mut second, "get melon", 1, "green"),
        "green",
        "right"
    );
    drop(ask_until(&mut second, "put kiwi brown", 1, "ok at"));
    assert_eq!(
        ask_until(&mut second, "shards", 2, "s1 [, m) at e1 in ns0 on n2"),
        "s1 [, m) at e1 in ns0 on n2\ns2 [m, ..) at e1 in ns0 on n2",
        "the new node holds every shard"
    );
    assert_eq!(
        ask_until(&mut second, "split t", 1, "ok"),
        "ok: s2 [m, t) at e2 in ns0 | s3 [t, ..) at e2 in ns0",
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
    assert_eq!(
        ask_until(&mut again, "get kiwi", 1, "brown"),
        "brown",
        "kept"
    );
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
    let announced = console.read(1);
    let addr = announced
        .strip_prefix("metrics at http://")
        .and_then(|rest| rest.strip_suffix("/metrics"))
        .unwrap_or_else(|| panic!("an address: {announced}"))
        .to_owned();
    drop(ask_until(&mut console, "put apple red", 1, "ok at"));
    drop(ask_until(
        &mut console,
        "durability default interval 40",
        1,
        "ok: ns0 cft keeps writes interval 40ms",
    ));
    // The node keeps its replicas as the record says on its next look.
    let kept = "oleaph_raft_flush_millis{shard=\"1\"} 40\n";
    let started = Instant::now();
    let mut page = http_get(&addr, "/metrics");
    while !page.contains(kept) && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(200));
        page = http_get(&addr, "/metrics");
    }
    assert!(page.contains(kept), "{kept:?} in {page}");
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
        http_get(&addr, "/").starts_with("HTTP/1.1 404 Not Found\r\n"),
        "elsewhere"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// What `oleaph key <dir> <flag>` prints of the node's caller.
fn caller_of(dir: &Path, flag: &str) -> String {
    let output = Command::new(OLEAPH)
        .arg("key")
        .arg(dir)
        .arg(flag)
        .output()
        .unwrap();
    assert!(output.status.success(), "key succeeds");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The consensus key `oleaph key --consensus` prints for `dir`.
fn consensus_key_of(dir: &Path) -> String {
    printed_key(dir, &["--consensus"])
}

/// The key the node in `dir` signs as a caller with: an operator's.
fn caller_key_of(dir: &Path) -> String {
    printed_key(dir, &["--caller-key"])
}

/// The principal the node in `dir` signs as a caller.
fn principal_of(dir: &Path) -> String {
    printed_key(dir, &["--caller"])
}

#[test]
fn a_node_runs_the_bft_shards_its_charters_seat_it_in() {
    let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (transport, consensus) = (key_of(dir.path()), consensus_key_of(dir.path()));
    assert!(
        consensus.starts_with("ml-dsa-65-ed25519:"),
        "a key: {consensus}"
    );
    assert_ne!(consensus, transport, "of its own");
    let charter = dir.path().join("charter");
    let seat = |node| format!("member {node} 127.0.0.1:1 {transport} {consensus} alice\n");

    // A charter that seats the node under keys not its own.
    let swapped = format!("member 1 127.0.0.1:1 {consensus} {transport} alice\n");
    std::fs::write(&charter, format!("shard 40\n{swapped}")).unwrap();
    let output = Command::new(OLEAPH)
        .args(["run", "--id", "1", "--listen", "127.0.0.1:0", "--bft"])
        .arg(&charter)
        .arg("--dir")
        .arg(other.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "fails");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("other keys"), "explains: {stderr}");

    // A committee of one runs, and runs again from its journal.
    std::fs::write(&charter, format!("shard 40\n{}", seat(1))).unwrap();
    let charter = charter.to_str().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--bft", charter];
    assert!(Console::start(&args, dir.path()).quit().is_empty(), "runs");
    assert!(dir.path().join("bft/40").is_dir(), "its journal");
    assert!(Console::start(&args, dir.path()).quit().is_empty(), "again");
}

#[test]
fn a_committee_endorses_and_makes_the_change_a_proposal_names() {
    let dir = tempfile::tempdir().unwrap();
    let (transport, consensus) = (key_of(dir.path()), consensus_key_of(dir.path()));
    let member = format!("member 1 127.0.0.1:1 {transport} {consensus} alice\n");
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
        lines[0].starts_with("peer 40 ") && lines[1] == format!("voter 1 {consensus}"),
        "the lines that make it a peer: {vouchers}"
    );

    let file = dir.path().join("proposal");
    let proposal = format!("# the same member, in the next epoch\nshard 40\nepoch 1\n{member}");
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
    let _committee = ask_until(&mut console, "committees", 2, "s40 epoch 1\nvoter 1");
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

/// Admits the operator of the node `console` runs, keeping its keys in
/// `dir`, to the registry s90, and records the node, whose consensus key
/// is `consensus`, through the registration `file`.
fn enrol(console: &mut Console, dir: &Path, file: &str, consensus: &str) {
    // Another operator's: the node vouches as a member only.
    let stranger = tempfile::tempdir().unwrap();
    let foreign = format!(
        "registry 90\noperator {}\n",
        caller_of(stranger.path(), "--caller-key")
    );
    std::fs::write(file, &foreign).unwrap();
    let countersigned = console.ask(&format!("vouch {file}"), 1);
    assert!(
        countersigned.starts_with("vouch 1 ml-dsa-65-ed25519:"),
        "{countersigned}"
    );
    let stranger_node = format!(
        "registry 90\nnode 2 {consensus} {} tokyo tokyo-1 8 32 1000\n",
        caller_of(stranger.path(), "--caller")
    );
    std::fs::write(file, &stranger_node).unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: this node signs none of it",
        "another operator's node"
    );

    let operator = format!("registry 90\noperator {}\n", caller_of(dir, "--caller-key"));
    std::fs::write(file, &operator).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        format!("error: {file}: no `signature <signature>` line of its operator"),
        "unsigned"
    );
    let signed = console.ask(&format!("vouch {file}"), 2);
    let lines: Vec<&str> = signed.lines().collect();
    assert!(
        matches!(lines.as_slice(), [vouch, signature]
            if vouch.starts_with("vouch 1 ml-dsa-65-ed25519:") && signature.starts_with("signature ml-dsa-65-ed25519:")),
        "as a member of the registry and as the operator: {signed}"
    );
    std::fs::write(file, format!("{operator}{signed}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 1",
        "admitted"
    );
    let caller = caller_of(dir, "--caller");
    let node = format!("registry 90\nnode 1 {consensus} {caller} tokyo tokyo-1 8 32 1000\n");
    std::fs::write(file, &node).unwrap();
    let signature = console.ask(&format!("vouch {file}"), 1);
    assert!(
        signature.starts_with("signature ml-dsa-65-ed25519:"),
        "{signature}"
    );
    std::fs::write(file, format!("{node}{signature}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 2",
        "recorded"
    );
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
    let stranger = caller_of(tempfile::tempdir().unwrap().path(), "--caller");
    std::fs::write(
        file,
        format!("registry 90\nlisten 1 1 127.0.0.1:7001 {transport} {stranger}\n"),
    )
    .unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: this node signs none of it",
        "another operator's word"
    );
    let caller = caller_of(dir, "--caller");
    let listen = format!("registry 90\nlisten 1 1 127.0.0.1:7001 {transport} {caller}\n");
    std::fs::write(file, &listen).unwrap();
    let signature = console.ask(&format!("vouch {file}"), 1);
    assert!(
        signature.starts_with("signature ml-dsa-65-ed25519:"),
        "{signature}"
    );
    std::fs::write(file, format!("{listen}{signature}\n")).unwrap();
    let said = console.ask(&format!("register {file}"), 1);
    assert!(
        said.starts_with("ok: the registry is at version "),
        "{said}"
    );
}

/// Has the operator of the node `console` runs, keeping its keys in
/// `dir`, claim namespace 5 in the registry s90, and s40 take its word,
/// through the registration `file`.
fn take_word(console: &mut Console, dir: &Path, file: &str) {
    // Another operator's: the node signs only as a member of the ledger.
    let stranger = caller_of(tempfile::tempdir().unwrap().path(), "--caller");
    std::fs::write(file, format!("registry 90\nnamespace 6 other {stranger}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: this node signs none of it",
        "another operator's namespace"
    );
    std::fs::write(file, format!("registry 90\nshard 40\nleave 6 {stranger}\n")).unwrap();
    let endorsed = console.ask(&format!("vouch {file}"), 1);
    assert!(
        endorsed.starts_with("endorsement 1 ml-dsa-65-ed25519:"),
        "{endorsed}"
    );

    let caller = caller_of(dir, "--caller");
    let claim = format!("registry 90\nnamespace 5 logs {caller}\n");
    std::fs::write(file, &claim).unwrap();
    let signature = console.ask(&format!("vouch {file}"), 1);
    std::fs::write(file, format!("{claim}{signature}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 5",
        "claimed"
    );
    let leave = format!("registry 90\nshard 40\nleave 5 {caller}\n");
    std::fs::write(file, &leave).unwrap();
    let consents = console.ask(&format!("vouch {file}"), 2);
    let lines: Vec<&str> = consents.lines().collect();
    assert!(
        matches!(lines.as_slice(), [endorsement, operator]
            if endorsement.starts_with("endorsement 1 ml-dsa-65-ed25519:")
                && operator.starts_with("signature ml-dsa-65-ed25519:")),
        "as a member of the ledger and as the namespace's operator: {consents}"
    );
    std::fs::write(file, format!("{leave}{consents}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 6",
        "left"
    );
}

/// Has the operator of the node `console` runs, keeping its keys in
/// `dir`, say in the registry s90 where its region meta listens, its
/// node alone, through the registration `file`.
fn locate(console: &mut Console, dir: &Path, file: &str, transport: &str) {
    let stranger = caller_of(tempfile::tempdir().unwrap().path(), "--caller");
    let theirs = format!("registry 90\nregion {stranger} 1\nentry 1 127.0.0.1:1 {transport}\n");
    std::fs::write(file, theirs).unwrap();
    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: this node signs none of it",
        "another operator's region"
    );
    let caller = caller_of(dir, "--caller");
    let region = format!("registry 90\nregion {caller} 1\nentry 1 127.0.0.1:1 {transport}\n");
    std::fs::write(file, &region).unwrap();
    let signature = console.ask(&format!("vouch {file}"), 1);
    assert!(
        signature.starts_with("signature ml-dsa-65-ed25519:"),
        "{signature}"
    );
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

/// Finds the namespace `logs`, which the operator of the node `console`
/// runs, keeping its keys in `dir`, claimed, as a client that starts from
/// the charter `registry` does: before and after the operator says where
/// its region meta listens, through the registration `file`.
fn find_logs(console: &mut Console, dir: &Path, file: &str, transport: &str, registry: &str) {
    let caller = caller_of(dir, "--caller");
    let find = format!("find {registry} logs");
    assert_eq!(
        console.ask(&find, 1),
        format!("logs is ns5, run by {caller}, who has not said where its region meta listens"),
        "before its operator said"
    );
    locate(console, dir, file, transport);
    assert_eq!(
        console.ask(&find, 1),
        format!("logs is ns5, run by {caller} with region meta 1@127.0.0.1:1"),
        "once its operator said"
    );
    assert_eq!(
        console.ask(&format!("find {registry} nowhere"), 1),
        "no namespace is named nowhere",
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
/// or after 30 seconds.
fn awaited(
    console: &mut Console,
    command: &str,
    lines: usize,
    done: impl Fn(&str) -> bool,
) -> String {
    let started = Instant::now();
    let mut shown = console.ask(command, lines);
    while !done(&shown) && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
        shown = console.ask(command, lines);
    }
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
    let followed =
        "s40 terms 2: proven, peer s40, peer s90, mix ns5, follow s90 at 6\ns90 terms 0: proven";
    let started = Instant::now();
    let mut terms = console.ask("terms", 2);
    while terms != followed && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
        terms = console.ask("terms", 2);
    }
    assert_eq!(terms, followed, "whom the registry lists");
    assert_eq!(
        console.ask("list 40", 1),
        "error: no member of s90 proves a version later than s40 follows",
        "once"
    );
}

#[test]
fn the_registry_records_the_shards_its_committee_vouches_for() {
    let dir = tempfile::tempdir().unwrap();
    let (transport, consensus) = (key_of(dir.path()), consensus_key_of(dir.path()));
    // Where the node listens, as the charters say, so that a client
    // that starts from the registry's charter reaches it.
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let member = format!("member 1 {listen} {transport} {consensus} alice\n");
    let (registry, ledger) = (dir.path().join("registry"), dir.path().join("ledger"));
    std::fs::write(&registry, format!("shard 90\nregistry\n{member}")).unwrap();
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
    enrol(&mut console, dir.path(), file, &consensus);

    // The ledger's charter, as a registration.
    let charter = format!("registry 90\nshard 40\n{member}");
    std::fs::write(file, &charter).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: the meta shard's committee does not consent: \
         0 signatures where 1 are needed",
        "unsigned"
    );
    let vouched = console.ask(&format!("vouch {file}"), 2);
    let lines: Vec<&str> = vouched.lines().collect();
    assert!(
        lines[0].starts_with("endorsement 1 ml-dsa-65-ed25519:")
            && lines[1].starts_with("vouch 1 ml-dsa-65-ed25519:"),
        "as a member of both committees: {vouched}"
    );
    std::fs::write(file, format!("{charter}{vouched}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 3",
        "recorded"
    );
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
    let change = format!("shard 40\nepoch 1\n{member}");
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
    let changed = awaited(&mut console, "registry 90", 2, |shown| {
        shown.starts_with("s40 epoch 1 domain ")
    });
    assert!(changed.starts_with("s40 epoch 1 domain "), "{changed}");
    std::fs::write(file, format!("registry 90\n{change}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "error: the committee of today does not consent: a change to epoch 1 from epoch 1",
        "recorded once"
    );

    assert_eq!(
        console.ask(&format!("vouch {file}"), 1),
        "error: a change to epoch 1 from epoch 1",
        "a change needs no vouch, and is made already"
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
fn a_client_finds_a_bft_namespace_by_name_in_the_registry() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (transport, consensus) = (key_of(dir.path()), consensus_key_of(dir.path()));
    let client_key = key_of(client_dir.path());
    // Where the node listens, as the charters say: a client that starts
    // from the registry's charter reaches it there.
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let member = format!("member 1 {listen} {transport} {consensus} alice\n");
    let (registry, ledger) = (dir.path().join("registry"), dir.path().join("ledger"));
    std::fs::write(&registry, format!("shard 90\nregistry\n{member}")).unwrap();
    let charter = format!("shard 40\nnamespace 7 ledger\n{member}");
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
            "--registry",
            registry,
            "--namespace",
            "ledger",
        ];
        client(&[common.as_slice(), args].concat())
    };
    let (unnamed, why) = in_ledger(&["get", "a"]);
    assert!(!unnamed, "not recorded yet: {why}");
    assert!(why.contains("no namespace ledger"), "{why}");

    let file = dir.path().join("registration");
    let file = file.to_str().unwrap();
    enrol(&mut console, dir.path(), file, &consensus);
    let registration = format!("registry 90\n{charter}");
    std::fs::write(file, &registration).unwrap();
    let vouched = console.ask(&format!("vouch {file}"), 2);
    std::fs::write(file, format!("{registration}{vouched}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("register {file}"), 1),
        "ok: the registry is at version 3",
        "the ledger chartered, with its name"
    );

    let started = Instant::now();
    let mut wrote = in_ledger(&["put", "a", "found"]);
    while !wrote.1.starts_with("committed at") {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no commit: {wrote:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
        wrote = in_ledger(&["put", "a", "found"]);
    }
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
    split_ledger(&mut console, dir.path(), file);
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
    let found = console.ask(&format!("find {registry} ledger"), 1);
    assert!(
        found.starts_with("ledger is ns7, kept by s40 in epoch 0 with members ")
            && found.contains("; s91 in epoch 0 with members "),
        "{found}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has s40, which the node `console` runs alone with its files in `dir`,
/// follow the registry s90, whose committee sets a ceiling of one byte
/// through the registration `file`, so that s40 splits.
fn split_ledger(console: &mut Console, dir: &Path, file: &str) {
    assert_eq!(
        console.ask("divide 40", 1),
        "error: s40 follows no registry",
        "not yet"
    );
    let vouchers = console.ask("vouchers", 4);
    let peer = vouchers
        .lines()
        .skip_while(|line| !line.starts_with("peer 90 "))
        .collect::<Vec<_>>()
        .join("\n");
    amend(console, dir, 0, &peer);
    amend(console, dir, 1, "follow 90");
    let followed = awaited(console, "terms", 2, |terms| terms.contains("follow s90"));
    assert!(followed.contains("follow s90"), "{followed}");
    assert_eq!(console.ask("divide 40", 1), "none to split", "128 MiB");
    let requirements = "registry 90\nrequirements 1 0 0 0 any any 50 8 3 1B\n";
    std::fs::write(file, requirements).unwrap();
    let vouch = console.ask(&format!("vouch {file}"), 1);
    std::fs::write(file, format!("{requirements}{vouch}\n")).unwrap();
    let set = console.ask(&format!("register {file}"), 1);
    assert!(set.starts_with("ok: the registry is at version "), "{set}");
    assert_eq!(
        console.ask("divide 40", 1),
        "ok: endorsed splitting s40 at z",
        "at the key that halves it"
    );
    assert_eq!(
        console.ask("divide 40", 1),
        "none to split",
        "endorsed already"
    );
    // The node, a member of the registry's committee, records the split
    // on its own, and starts the new shard's replica once s40 follows.
    let born = awaited(console, "divide 91", 1, |shown| shown == "none to split");
    assert_eq!(born, "none to split", "s91 runs here, with one key");
    let recorded = console.ask("registry 90", 3);
    assert!(recorded.contains("\ns91 epoch 0 "), "{recorded}");
}

#[test]
fn a_charter_makes_a_bft_namespace_clients_are_routed_to() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (transport, consensus) = (key_of(dir.path()), consensus_key_of(dir.path()));
    let client_key = key_of(client_dir.path());
    let charter = dir.path().join("charter");
    std::fs::write(
        &charter,
        format!(
            "shard 40\nnamespace 7 ledger\nmember 1 127.0.0.1:1 {transport} {consensus} alice\n"
        ),
    )
    .unwrap();
    let charter = charter.to_str().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--client",
            &client_key,
            "--bft",
            charter,
            "--found",
        ],
        dir.path(),
    );
    let started = Instant::now();
    while !console.ask("put a plain", 1).starts_with("ok at") {
        assert!(started.elapsed() < Duration::from_secs(20), "no leader");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        console.ask("namespace audit bft", 1),
        "error: a bft namespace is made by its committee's charter: `namespace <id> <name>`",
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
    let ledger = |args: &[&str]| {
        let common = [
            "--dir",
            client_dir,
            "--peer",
            &peer,
            "--namespace",
            "ledger",
        ];
        client(&[common.as_slice(), args].concat())
    };
    // The node records the namespace in the meta shard once it leads it.
    let mut wrote = ledger(&["put", "a", "chartered"]);
    while !wrote.1.starts_with("committed at") {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no commit: {wrote:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
        wrote = ledger(&["put", "a", "chartered"]);
    }
    let (read, shown) = ledger(&["get", "a"]);
    assert!(read, "reads: {shown}");
    assert_eq!(shown.lines().next(), Some("a = chartered"), "{shown}");
    assert_eq!(console.ask("get a", 1), "plain", "apart from the default");
    assert_eq!(
        console.ask("namespaces", 2),
        "default ns0 cft sync checksummed\nledger ns7 bft sync signed",
        "listed"
    );
    assert!(console.ask("operator", 1).starts_with("ok: "), "claimed");
    assert_eq!(
        console.ask("move ledger a.. to pages", 1),
        "error: ns7 bft is not crash fault tolerant: its committee keeps its keys",
        "not out of one"
    );

    mixing_needs_leave(&mut console, dir.path(), client_dir, &peer);
    moves_into_ledger(&mut console, dir.path(), client_dir, &peer);
    assert!(console.quit().is_empty(), "nothing more");
}

/// The region's operator moves a span of the default namespace's keys
/// into the BFT `ledger` from the console: it is recorded and stops while
/// the ledger's terms do not feed the operator, and lands and leaves the
/// default once they do.
fn moves_into_ledger(console: &mut Console, dir: &Path, client_dir: &str, peer: &str) {
    assert!(
        console.ask("put m moved", 1).starts_with("ok at"),
        "written"
    );
    assert_eq!(
        console.ask("move default k..n into ledger", 1),
        "error: move 0: default k..n to namespace ledger, recorded, \
         but stopped: the shard refused the import: Unfed",
        "not fed yet"
    );
    assert_eq!(console.ask("get m", 1), "moved", "left where it was");
    let operator = principal_of(dir);
    amend(console, dir, 1, &format!("feed {operator} 0 k..n"));
    let carried = console.ask("move default k..n into ledger", 1);
    assert!(
        carried.starts_with(
            "ok: move 1: default k..n to namespace ledger, recorded; moved, landed at "
        ),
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
        "--namespace",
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

/// One transaction across the default namespace and the BFT `ledger`
/// commits only once the console gives them leave to mix, and the
/// ledger's committee amends its terms to take the default's word.
fn mixing_needs_leave(console: &mut Console, dir: &Path, client_dir: &str, peer: &str) {
    let default = |args: &[&str]| {
        let common = ["--dir", client_dir, "--peer", peer];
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
        "ok: default and ledger may share a transaction, as ns0+ns7; \
         amend the bft side's terms with `mix 0`",
        "leave"
    );
    assert_eq!(console.ask("terms", 1), "s40 terms 0: proven", "proven");
    let file = dir.join("amendment");
    let amendment = "# take the default namespace's word\nshard 40\nserial 0\nmix 0\n";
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
        "s40 terms 1: proven, mix ns0",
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
        console.ask("namespaces", 3),
        "default ns0 cft sync checksummed\nledger ns7 bft sync signed\nmix ns0+ns7",
        "and the pair"
    );
}

/// A port no one listens on over UDP, for a node's QUIC endpoint.
fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Where the node `console` started serves Redis clients.
fn serving(console: &Console) -> String {
    let serving = console.read(1);
    serving
        .strip_prefix("serving default to Redis clients at ")
        .unwrap_or_else(|| panic!("serving: {serving:?}"))
        .to_owned()
}

/// A connection to the Redis server at `addr` that listens on `channel`.
fn subscribed(addr: &str, channel: &str) -> std::net::TcpStream {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(stream, "SUBSCRIBE {channel}\r\n").unwrap();
    let confirmed = format!(
        "*3\r\n$9\r\nsubscribe\r\n${}\r\n{channel}\r\n:1\r\n",
        channel.len()
    );
    let mut read = vec![0_u8; confirmed.len()];
    std::io::Read::read_exact(&mut stream, &mut read).unwrap();
    assert_eq!(String::from_utf8(read).unwrap(), confirmed, "subscribed");
    stream
}

#[test]
fn a_message_published_at_one_node_reaches_listeners_at_the_others() {
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let keys: Vec<String> = dirs.iter().map(|dir| key_of(dir.path())).collect();
    let ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    let peer = |i: usize| format!("{}=127.0.0.1:{},{}", i + 1, ports[i], keys[i]);
    let start = |i: usize, founds: bool| {
        let (id, listen) = ((i + 1).to_string(), format!("127.0.0.1:{}", ports[i]));
        let others: Vec<String> = (0..3).filter(|j| *j != i).map(peer).collect();
        let mut args = vec!["--id", &id, "--listen", &listen, "--redis", "127.0.0.1:0"];
        for other in &others {
            args.extend(["--peer", other.as_str()]);
        }
        if founds {
            args.push("--found");
        }
        Console::start(&args, dirs[i].path())
    };
    let (second, third) = (start(1, false), start(2, false));
    let first = start(0, true);
    let addrs: Vec<String> = [&first, &second, &third].map(serving).into();
    // The two that joined follow the first: neither leads a shard.
    let mut listener = subscribed(&addrs[2], "news");
    let mut publisher = std::net::TcpStream::connect(&addrs[1]).unwrap();
    publisher.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    let message = "*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$2\r\nhi\r\n";
    listener
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let started = Instant::now();
    let mut heard = Vec::new();
    // A node spreads to the others once the cluster has a leader, and it
    // learned where they serve.
    while !String::from_utf8_lossy(&heard).contains(message) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "heard {heard:?}"
        );
        publisher.write_all(b"PUBLISH news hi\r\n").unwrap();
        let mut replied = [0_u8; 4];
        std::io::Read::read_exact(&mut publisher, &mut replied).unwrap();
        assert_eq!(&replied, b":0\r\n", "none listens at the second");
        let mut buffer = [0_u8; 256];
        if let Ok(length) = std::io::Read::read(&mut listener, &mut buffer) {
            heard.extend_from_slice(buffer.get(..length).unwrap());
        }
    }
    for console in [first, second, third] {
        drop(console.quit());
    }
}
