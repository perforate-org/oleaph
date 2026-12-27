//! The console a node serves to browsers.

use std::process::{Command, Output};

use oleaph_crypto::{KeyPurpose, NodeSecret};
use serde_json::Value;

use super::{Console, OLEAPH, apps};

/// The host the browser of the tests opens the console at.
const HOST: &str = "localhost:7500";

/// Runs node 1 in `dir`, with its console: where that is.
fn opened(options: &[&str], dir: &std::path::Path) -> (Console, String) {
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
    args.extend(["--console", "127.0.0.1:0", "--found"]);
    args.extend(options);
    let console = Console::start(&args, dir);
    let told = console.read(1);
    let addr = told
        .strip_prefix("the console at http://")
        .unwrap_or_else(|| panic!("the console: {told:?}"))
        .to_owned();
    (console, addr)
}

/// What `oleaph console` says of the node in `dir`.
fn invite(dir: &std::path::Path) -> Output {
    let mut command = Command::new(OLEAPH);
    command.arg("console").arg(dir).output().unwrap()
}

/// The status and the body of what `addr` answers to a request signed by
/// the key of `seed`.
fn signed(addr: &str, seed: u8, (method, path): (&str, &str), body: &str) -> (String, String) {
    let (signer, _, expiry) = apps::signer_of(seed);
    let headers = signer
        .headers(
            (&method.parse().unwrap(), HOST, path),
            body.as_bytes(),
            expiry,
        )
        .unwrap();
    let headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    let host = format!("{HOST}\r\n{}", headers.join("\r\n"));
    let said = apps::http_to(addr, &host, (method, path), body);
    let (head, told) = said.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap();
    (status.to_owned(), told.to_owned())
}

/// The seed of the operator's key.
const OPERATOR: u8 = 7;

/// Has the operator's browser open a link to the console of the node in
/// `dir`, which is at `addr`.
fn sign_in(addr: &str, dir: &std::path::Path) {
    let made = invite(dir);
    assert!(made.status.success(), "{made:?}");
    let made = String::from_utf8(made.stdout).unwrap();
    let port = addr.rsplit_once(':').unwrap().1;
    let link = format!("http://localhost:{port}/#invite=");
    let secret = made.lines().next().unwrap().strip_prefix(&link);
    let secret = secret.unwrap_or_else(|| panic!("a link: {made}"));
    let (status, told) = signed(addr, OPERATOR, ("POST", "/api/operators"), secret);
    assert_eq!(status, "200", "{told}");
}

/// What the node at `addr` tells the operator it sees.
fn overview(addr: &str) -> Value {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/overview"), "");
    assert_eq!(status, "200", "{told}");
    serde_json::from_str(&told).unwrap()
}

#[test]
fn an_operator_s_browser_sees_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let refused = invite(dir.path());
    assert!(!refused.status.success(), "no node serves it: {refused:?}");
    let (mut console, addr) = opened(&[], dir.path());
    super::until_ok(
        &mut |line, lines| console.ask(line, lines),
        "put a 1",
        "it leads",
    );
    let page = apps::http(&addr, "GET", "/", "");
    assert!(page.starts_with("HTTP/1.1 200 "), "{page}");

    let (status, _) = signed(&addr, 8, ("GET", "/api/overview"), "");
    assert_eq!(status, "403");

    sign_in(&addr, dir.path());
    let seen = overview(&addr);
    assert_eq!(seen["node"]["id"], "1");
    assert!(seen["asOf"].as_u64() >= seen["node"]["started"].as_u64());
    let shards = seen["shards"].as_array().unwrap();
    assert!(!shards.is_empty(), "{seen}");
    for shard in shards {
        let replica = &shard["replica"];
        assert_eq!(replica["assurance"], "cft", "{shard}");
        assert_eq!(replica["role"], "leader", "{shard}");
        assert_eq!(replica["leader"], "1", "{shard}");
        assert!(replica["applied"].as_u64() > Some(0), "{shard}");
        assert!(replica["load"]["writes"].is_u64(), "{shard}");
        assert_eq!(shard["members"][0]["id"], "1", "{shard}");
        assert_eq!(shard["members"][0]["votes"], "voter", "{shard}");
    }
    assert_eq!(seen["cluster"]["namespaces"][0]["name"], "default");
    assert_eq!(seen["cluster"]["namespaces"][0]["assurance"], "cft");
}

#[test]
fn a_console_opens_while_no_shard_has_a_leader() {
    let dir = tempfile::tempdir().unwrap();
    // The other voter never runs, so that no majority elects a leader.
    let transport = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
    let peer = format!("2=127.0.0.1:9,{transport}");
    let (_console, addr) = opened(&["--peer", &peer], dir.path());
    sign_in(&addr, dir.path());
    let seen = overview(&addr);
    let shards = seen["shards"].as_array().unwrap();
    assert!(!shards.is_empty(), "{seen}");
    for shard in shards {
        assert_eq!(shard["replica"]["leader"], Value::Null, "{shard}");
        assert_eq!(shard["members"].as_array().unwrap().len(), 2, "{shard}");
    }
}
