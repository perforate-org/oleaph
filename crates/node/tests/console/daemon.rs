//! Resident programs that `oleaph daemon` runs.

use std::io::{BufRead as _, BufReader, Lines, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::channel;

use super::apps::{GUEST, committee_of_one, http, http_until, on_ledger, peer_of};
use super::tenants::{free_door, hosting, lodge};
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

    let url = line();
    let (password, server) = url
        .strip_prefix("redis://:")
        .and_then(|rest| rest.split_once('@'))
        .unwrap();
    let mut redis = TcpStream::connect(server).unwrap();
    let shows = format!("AUTH {password}");
    for (command, expected) in [
        ("INCR total", "-NOAUTH"),
        (&shows, "+OK"),
        ("INCR total", ":1"),
        ("INCR total", ":2"),
        ("EVAL return(redis.call('GET',KEYS[1])..'!') 1 total", "$2"),
    ] {
        writeln!(redis, "{command}\r").unwrap();
        let mut reply = [0; 64];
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
        let principal = principal_told(&mut runner, "clerk");
        (Self(runner), principal)
    }
}

/// The principal that the daemon `name`, whose lines `runner` pipes, says that
/// it signs as.
fn principal_told(runner: &mut Child, name: &str) -> String {
    let said = BufReader::new(runner.stderr.take().unwrap()).lines();
    let (tells, told) = channel();
    // It goes on to say things, which are to go somewhere.
    let _reading = std::thread::spawn(move || {
        said.map_while(Result::ok)
            .for_each(|line| drop(tells.send(line)));
    });
    let signs = format!("{name} signs as ");
    let mut lines = std::iter::repeat_with(|| told.recv_timeout(ANSWER_TIMEOUT).unwrap());
    let principal = lines.find_map(|line| line.strip_prefix(&signs).map(str::to_owned));
    principal.unwrap()
}

/// Buys a seat of an app twice, and says what came of each.
const BUYS: &str = r#"
import os, time, urllib.error, urllib.request
def buy():
    call = urllib.request.Request(f"http://{os.environ['APP']}.oleaph.internal/buy/1",
                                  method="POST", data=os.environ["PAY"].encode())
    try:
        return urllib.request.urlopen(call)
    except urllib.error.HTTPError as refused:
        return refused
for _ in range(2):
    # Until the space of the app lets it in, that refuses it.
    while (reply := buy()).status not in (200, 409):
        time.sleep(0.2)
    print(reply.status, reply.read().decode(), flush=True)
time.sleep(600)
"#;

/// A daemon called `buyer` that buys a seat, until this is dropped.
pub(super) struct Buyer(Child, Lines<BufReader<ChildStdout>>);

impl Drop for Buyer {
    fn drop(&mut self) {
        // It tells its program to end too.
        let told = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ended = told.and_then(|_| self.0.wait());
    }
}

impl Buyer {
    /// Starts it with the client key in `dir`, by `joining`. It has `app` pay at
    /// `url`.
    pub(super) fn start(dir: &Path, joining: &[&str], (app, url): (&str, &str)) -> Self {
        Self::of(&mut Self::runner((dir, joining), (app, url)))
    }

    /// Starts one that calls an app of a BFT space, as [`Buyer::start`] does:
    /// itself and the principal it signs as.
    pub(super) fn start_signing(
        dir: &Path,
        joining: &[&str],
        bought: (&str, &str),
    ) -> (Self, String) {
        let mut runner = Self::runner((dir, joining), bought);
        let mut buyer = Self::of(runner.stderr(Stdio::piped()));
        let principal = principal_told(&mut buyer.0, "buyer");
        (buyer, principal)
    }

    fn runner((dir, joining): (&Path, &[&str]), (app, url): (&str, &str)) -> Command {
        let mut runner = Command::new(OLEAPH);
        let _runner = runner
            .args(["daemon", "buyer", "--dir", dir.to_str().unwrap()])
            .args(joining)
            .args(["--app", app, "--serve"])
            .args(["--", "python3", "-c", BUYS])
            .envs([("PAY", url), ("APP", app)])
            .stdout(Stdio::piped());
        runner
    }

    fn of(runner: &mut Command) -> Self {
        let mut running = runner.spawn().unwrap();
        let said = BufReader::new(running.stdout.take().unwrap()).lines();
        Self(running, said)
    }

    /// What its program says next.
    pub(super) fn said(&mut self) -> String {
        self.1.next().unwrap().unwrap()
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
    let addr = addr.as_str();
    assert_eq!(
        answered(&mut console, (addr, "default"), "one"),
        "ctx 201 one 2"
    );
    assert_eq!(
        answered(&mut console, (addr, "ledger"), "two"),
        "ctx 201 two 4"
    );
    assert_eq!(
        answered(&mut console, (addr, "ledger"), "three"),
        "ctx 201 three 6"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// What the app of a `space` that `node` serves hears of the clerk that it asks
/// with `body`, once the clerk answered.
fn answered(node: &mut Console, (addr, space): (&str, &str), body: &str) -> String {
    let target = |rest: &str| format!("/{space}/shop/{rest}");
    let mail = target(&format!("mail?key=k&arg=clerk&arg=/count&arg={body}"));
    let _asked = http_until(node, (addr, "POST", &mail), "HTTP/1.1 200 ");
    let mut taken = String::new();
    let _came = node.rounds_until("send", |_| {
        let got = http(addr, "POST", &target("take?key=k"), "");
        got.rsplit("\r\n").next().unwrap().clone_into(&mut taken);
        !taken.is_empty()
    });
    taken
}

//= docs/shared-shards.md#run-apps
//# [Daemons](daemons.md#apps-of-a-bft-space) of other spaces call the apps once the owner lets them
//# in.
//= docs/shared-shards.md#run-apps
//# An app may [ask something of a daemon](daemons.md#requests-from-a-bft-space) of another space, once
//# the owner lets that in, and is told its response as elsewhere.
#[test]
fn a_daemon_calls_and_answers_an_app_of_a_space_that_shares_a_shard() {
    let [node, afar] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let ours = afar.path();
    let addr = free_door();
    let more = ["--http", addr.as_str(), "--found"];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[key_of(ours)], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ours, &charters[..1], &["open", "ledger"]).0, "opened");
    let ledger = |rest: &[&str]| on_ledger(("apps", ours, &charters[0]), rest);
    assert!(ledger(&["install", "shop", GUEST]).0, "installs");
    let installing = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &installing, 1, "ok"));

    let peer = peer_of(&mut console, &key_of(node.path()));
    let joining = ["--peer", &peer, "--charter", &charters[0]];
    let (_clerk, principal) = Clerk::start(ours, &joining, &["--serve-space", "ledger"]);
    let (is_in, told) = ledger(&["daemons", &format!("clerk={principal}")]);
    assert!(is_in, "{told}");
    let own = (addr.as_str(), "default");
    assert_eq!(answered(&mut console, own, "one"), "ctx 201 one 2");
    let sharing = (addr.as_str(), "ledger");
    assert_eq!(answered(&mut console, sharing, "two"), "ctx 201 two 4");
    assert_eq!(answered(&mut console, sharing, "three"), "ctx 201 three 6");
    assert!(console.quit().is_empty(), "nothing more");
}
