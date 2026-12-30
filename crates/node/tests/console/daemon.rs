//! Resident programs that `oleaph daemon` runs.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use super::apps::{GUEST, controlled_from, http, http_until};
use super::{Console, OLEAPH, ask_for, once};

/// Shows how many of its variables hold the token, and what Node.js would
/// load and where it finds a Redis server, then lives on.
const SHOWS: &str =
    "env | grep -c a-bots-token; echo \"$NODE_OPTIONS\"; echo \"$REDIS_URL\"; exec sleep 600";

/// Runs a program with the client key in `dir`, and tells its runner to
/// end.
pub(crate) fn a_program_lives_as_long_as_its_runner(dir: &str, peer: &str) {
    let token = Path::new(dir).join("token");
    std::fs::write(&token, "a-bots-token\n").unwrap();
    // A runner starts its program once its machine reaches Discord. This one
    // takes connections and says nothing: the program starts all the same.
    let discord = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = discord.local_addr().unwrap();
    let mut runner = Command::new(OLEAPH)
        .args(["daemon", "bot", "--dir", dir, "--peer", peer])
        .arg("--discord-token")
        .arg(&token)
        .args(["--discord", &format!("ws://{at},http://{at}")])
        .args(["--redis", "127.0.0.1:0", "--", "sh", "-c", SHOWS])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(runner.stdout.take().unwrap());
    let mut line = || {
        let mut line = String::new();
        let _length = said.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    };
    assert_eq!(line(), "0", "the token is in no variable");
    let options = line();
    let hook = Path::new(dir).join("lenticel/node/preload.cjs");
    let hook = hook.canonicalize().unwrap();
    assert!(options.contains(hook.to_str().unwrap()), "{options}");

    let redis = line();
    let mut redis = TcpStream::connect(redis.strip_prefix("redis://").unwrap()).unwrap();
    for (command, expected) in [
        ("INCR total", ":1"),
        ("INCR total", ":2"),
        ("EVAL return(redis.call('GET',KEYS[1])..'!') 1 total", "$2"),
    ] {
        writeln!(redis, "{command}\r").unwrap();
        let mut reply = [0; 8];
        let length = redis.read(&mut reply).unwrap();
        let reply = String::from_utf8_lossy(reply.get(..length).unwrap_or_default());
        assert!(reply.starts_with(expected), "{command}: {reply}");
    }

    let told = Command::new("kill").arg(runner.id().to_string()).status();
    assert!(told.unwrap().success(), "told to end");
    assert!(runner.wait().unwrap().success(), "ends cleanly");
    // The program held the output open.
    let mut rest = String::new();
    let _length = said.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "", "the program ended too");
}

/// A Byzantine fault tolerant space, which `joining` names, keeps no
/// daemon's state.
pub(crate) fn no_daemon_in(joining: &[&str], dir: &Path) {
    let token = dir.join("token");
    std::fs::write(&token, "secret").unwrap();
    let discord = ["--discord-token", token.to_str().unwrap()];
    let args = [["bot"].as_slice(), joining, &discord, &["--", "true"]].concat();
    let (ran, why) = once("daemon", &args);
    assert!(!ran, "refused: {why}");
    assert_eq!(
        why, "oleaph: ledger is a byzantine fault tolerant space: a daemon needs a CFT one",
        "says why"
    );
}

/// A daemon called `clerk` that runs `clerk.py`, until this is dropped.
struct Clerk(Child);

impl Drop for Clerk {
    fn drop(&mut self) {
        // It tells its program to end too.
        let told = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ended = told.and_then(|_| self.0.wait());
    }
}

impl Clerk {
    /// Starts it with the client key in `dir`, by `joining` and `serving`.
    fn start(dir: &Path, joining: &[&str], serving: &[&str]) -> Self {
        let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/console/clerk.py");
        let runner = Command::new(OLEAPH)
            .args(["daemon", "clerk", "--dir", dir.to_str().unwrap()])
            .args(joining)
            .args(serving)
            .args(["--", "python3", program])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        Self(runner.unwrap())
    }
}

/// Apps ask a daemon before it runs and as it does, and get its answers.
#[test]
fn a_daemon_answers_what_apps_ask_of_it() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, addr, peer) = controlled_from(dir.path(), afar.path());
    let installing = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &installing, 1, "ok"));
    let asks = |node: &mut Console, body: &str| {
        let mail = format!("/default/shop/mail?key={body}&arg=clerk&arg=/&arg={body}");
        drop(http_until(node, (&addr, "POST", &mail), "HTTP/1.1 200 "));
    };
    let answered = |node: &mut Console, body: &str| {
        let take = format!("/default/shop/take?key={body}");
        let mut taken = String::new();
        let _came = node.rounds_until("keep", |_| {
            let got = http(&addr, "POST", &take, "");
            taken = got.rsplit("\r\n").next().unwrap().to_owned();
            !taken.is_empty()
        });
        taken
    };
    asks(&mut console, "one");
    let _clerk = Clerk::start(afar.path(), &["--peer", &peer], &["--serve"]);
    assert_eq!(answered(&mut console, "one"), "ctx 201 heard one");
    asks(&mut console, "two");
    assert_eq!(answered(&mut console, "two"), "ctx 201 heard two");
    assert!(console.quit().is_empty(), "nothing more");
}
