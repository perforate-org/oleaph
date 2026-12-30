//! Resident programs that `oleaph daemon` runs.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;

use super::apps::{GUEST, committee_of_one, http, http_until, on_ledger, peer_of};
use super::{ANSWER_TIMEOUT, Console, OLEAPH, ask_for, key_of, once};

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
    /// Starts it with the client key in `dir`, by `joining` and `serving`:
    /// itself and the principal it signs as.
    fn start(dir: &Path, joining: &[&str], serving: &[&str]) -> (Self, String) {
        let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/console/clerk.py");
        let mut runner = Command::new(OLEAPH)
            .args(["daemon", "clerk", "--dir", dir.to_str().unwrap()])
            .args(joining)
            .args(["--app", "shop.ledger"])
            .args(serving)
            .args(["--", "python3", program])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let said = BufReader::new(runner.stderr.take().unwrap()).lines();
        let clerk = Self(runner);
        let (tells, told) = channel();
        // It goes on to say things, which are to go somewhere.
        let _reading = std::thread::spawn(move || {
            said.map_while(Result::ok)
                .for_each(|line| drop(tells.send(line)));
        });
        let mut lines = std::iter::repeat_with(|| told.recv_timeout(ANSWER_TIMEOUT).unwrap());
        let principal = lines.find_map(|line| {
            let principal = line.strip_prefix("clerk signs as ")?;
            Some(principal.to_owned())
        });
        (clerk, principal.unwrap())
    }
}

/// An app asks a daemon, which asks an app of a BFT space in turn, once that
/// space lets it in; and so does an app of the BFT space.
#[test]
fn a_daemon_answers_apps_with_what_one_of_a_bft_space_says() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ours = afar.path();
    let (mut console, addr, charter) = committee_of_one(dir.path(), (ours, ours));
    let node_key = key_of(dir.path());
    let peer = peer_of(&mut console, &node_key);
    let ledger = |rest: &[&str]| on_ledger(("apps", ours, &charter), rest).0;
    assert!(ledger(&["install", "shop", GUEST]), "installs");
    let installing = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &installing, 1, "ok"));

    // The app of the same name in its own space counts otherwise.
    let own = (&*addr, "POST", "/default/shop/add?key=n&arg=100");
    let _counted = http_until(&mut console, own, "HTTP/1.1 200 ");

    let joining = ["--peer", &peer, "--charter", &charter];
    let (_clerk, principal) = Clerk::start(ours, &joining, &["--serve-space", "ledger"]);
    assert!(ledger(&["daemons", &format!("clerk={principal}")]), "in");
    let answered = |node: &mut Console, space: &str, body: &str| {
        let target = |rest: &str| format!("/{space}/shop/{rest}");
        let mail = target(&format!("mail?key=k&arg=clerk&arg=/count&arg={body}"));
        let _asked = http_until(node, (&addr, "POST", &mail), "HTTP/1.1 200 ");
        let mut taken = String::new();
        let _came = node.rounds_until("send", |_| {
            let got = http(&addr, "POST", &target("take?key=k"), "");
            taken = got.rsplit("\r\n").next().unwrap().to_owned();
            !taken.is_empty()
        });
        taken
    };
    assert_eq!(answered(&mut console, "default", "one"), "ctx 201 one 2");
    assert_eq!(answered(&mut console, "ledger", "two"), "ctx 201 two 4");
    assert_eq!(answered(&mut console, "ledger", "three"), "ctx 201 three 6");
    assert!(console.quit().is_empty(), "nothing more");
}
