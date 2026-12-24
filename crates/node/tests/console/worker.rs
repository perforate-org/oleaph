//! Resident programs that `oleaph worker` runs.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};

use super::{OLEAPH, once};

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
        .args(["worker", "bot", "--dir", dir, "--peer", peer])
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

/// A Byzantine fault tolerant namespace, which `joining` names, keeps no
/// worker's state.
pub(crate) fn no_worker_in(joining: &[&str], dir: &Path) {
    let token = dir.join("token");
    std::fs::write(&token, "secret").unwrap();
    let discord = ["--discord-token", token.to_str().unwrap()];
    let args = [["bot"].as_slice(), joining, &discord, &["--", "true"]].concat();
    let (ran, why) = once("worker", &args);
    assert!(!ran, "refused: {why}");
    assert_eq!(
        why, "oleaph: ledger is a byzantine fault tolerant namespace: a worker needs a CFT one",
        "says why"
    );
}
