//! Resident programs that `oleaph worker` runs.

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::Path;
use std::process::{Command, Stdio};

use super::{OLEAPH, once};

/// Shows how many of its variables hold the token, and what Node.js would
/// load, then lives on.
const SHOWS: &str = "env | grep -c a-bots-token; echo \"$NODE_OPTIONS\"; exec sleep 600";

/// Runs a program with the client key in `dir`, and tells its runner to
/// end.
pub(crate) fn a_program_lives_as_long_as_its_runner(dir: &str, peer: &str) {
    let token = Path::new(dir).join("token");
    std::fs::write(&token, "a-bots-token\n").unwrap();
    let mut runner = Command::new(OLEAPH)
        .args(["worker", "bot", "--dir", dir, "--peer", peer])
        .arg("--discord-token")
        .arg(&token)
        // Nobody listens there: the program starts all the same.
        .args(["--discord", "ws://127.0.0.1:9,http://127.0.0.1:9"])
        .args(["--", "sh", "-c", SHOWS])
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
