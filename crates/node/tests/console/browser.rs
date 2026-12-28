//! The console a node serves to browsers.

use std::process::{Command, Output};

use oleaph_crypto::{KeyPurpose, NodeSecret};
use serde_json::{Value, json};

use super::postgres::certified;
use super::{Console, OLEAPH, apps};

/// The host the browser of the tests opens the console at.
const HOST: &str = "localhost:7500";

/// Runs node 1 in `dir`, with its console, and an entry for HTTP: where
/// the two are, the latter as the origins it answers at.
fn opened(options: &[&str], dir: &std::path::Path) -> (Console, String, String) {
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
    args.extend(["--console", "127.0.0.1:0", "--http", "127.0.0.1:0"]);
    args.push("--found");
    args.extend(options);
    let console = Console::start(&args, dir);
    let told = |before: &str| {
        let line = console.read(1);
        let addr = line.strip_prefix(before);
        addr.unwrap_or_else(|| panic!("{line:?}")).to_owned()
    };
    let web = told("calling apps over HTTP at ");
    let addr = told("the console at http://");
    (console, addr, web)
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

/// The bytes the node at `addr` tells the operator that it measured last of
/// the space `default`: none before the first time.
fn measured(addr: &str) -> u64 {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/history/0"), "");
    assert_eq!(status, "200", "{told}");
    let track: Value = serde_json::from_str(&told).unwrap();
    let last = track.get("bytes").and_then(Value::as_array);
    let last = last.and_then(|bytes| bytes.last());
    last.and_then(Value::as_u64).unwrap_or(0)
}

/// The least that the key and the value the test puts take, in bytes.
const WRITTEN: u64 = 2;

#[test]
fn an_operator_s_browser_sees_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let refused = invite(dir.path());
    assert!(!refused.status.success(), "no node serves it: {refused:?}");
    let (mut console, addr, web) = opened(&[], dir.path());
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
    assert!(seen["asOf"].as_u64() >= seen["started"].as_u64());
    assert!(seen["room"]["total"].as_u64() > seen["room"]["free"].as_u64());
    let web = web.strip_prefix("http://").unwrap();
    assert_eq!(seen["node"]["doors"], json!({ "http": web }), "{seen}");
    let peer = seen["node"]["peer"].as_str().unwrap();
    assert!(peer.starts_with("127.0.0.1:"), "{peer}");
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
    assert_eq!(seen["cluster"]["spaces"][0]["name"], "default");
    assert_eq!(seen["cluster"]["spaces"][0]["assurance"], "cft");

    assert!(
        console.rounds_until("beat", |_| measured(&addr) >= WRITTEN),
        "the node measures itself every ten seconds"
    );
    let bytes = measured(&addr);
    let held = shards.iter().find(|shard| shard["id"] == "1").unwrap();
    let held = held["replica"]["bytes"].as_u64().unwrap();
    assert!(bytes <= held, "none of the meta shard's: {bytes} of {held}");
}

#[test]
fn a_console_tells_how_the_other_nodes_fare() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let nodes: Vec<_> = (1..)
        .zip(&dirs)
        .map(|(id, dir)| {
            (
                id,
                dir,
                super::redis::free_port(),
                super::key_of(dir.path()),
            )
        })
        .collect();
    let start = |me: u64, more: &[&str]| {
        let mut args = vec!["--id".to_owned(), me.to_string()];
        for (id, _, port, key) in &nodes {
            let addr = format!("127.0.0.1:{port}");
            args.extend(if *id == me {
                ["--listen".to_owned(), addr]
            } else {
                ["--peer".to_owned(), format!("{id}={addr},{key}")]
            });
        }
        let args: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .chain(more.to_vec())
            .collect();
        let (_, dir, ..) = nodes.iter().find(|(id, ..)| *id == me).unwrap();
        Console::start(&args, dir.path())
    };
    let (second, third) = (start(2, &[]), start(3, &[]));
    let mut first = start(1, &["--found", "--console", "127.0.0.1:0"]);
    let addr = first.read(1);
    let addr = addr.strip_prefix("the console at http://").unwrap();
    let (_, dir, ..) = nodes.first().unwrap();
    sign_in(addr, dir.path());

    let other = |id: &str| {
        let seen = overview(addr);
        let others = seen["others"].as_array().unwrap();
        others.iter().find(|node| node["id"] == id).cloned()
    };
    // Each says what it holds, once it holds it.
    for id in ["2", "3"] {
        assert!(
            first.rounds_until("beat", |_| {
                let shards = other(id).and_then(|node| node["fare"]["shards"].as_array().cloned());
                shards.is_some_and(|shards| !shards.is_empty())
            }),
            "node {id}: {:?}",
            other(id)
        );
        assert_eq!(other(id).unwrap()["standing"], "answering");
    }
    // The leader tells who lacks how much of what it committed.
    let caught_up = |seen: &Value| {
        let shards = seen["shards"].as_array().unwrap();
        let led = shards
            .iter()
            .filter(|shard| shard["replica"]["role"] == "leader");
        let seats: Vec<Value> = led
            .flat_map(|shard| shard["members"].as_array().unwrap().clone())
            .collect();
        !seats.is_empty() && seats.iter().all(|seat| seat["behind"] == 0)
    };
    assert!(
        first.rounds_until("beat", |_| caught_up(&overview(addr))),
        "{}",
        overview(addr)
    );

    drop(third.quit());
    assert!(
        first.rounds_until("beat", |_| other("3").unwrap()["standing"] == "silent"),
        "{:?}",
        other("3")
    );
    let gone = other("3").unwrap();
    assert!(gone["last"].is_u64(), "{gone}");
    assert!(gone["fare"]["version"].is_string(), "as it was: {gone}");
    assert_eq!(other("2").unwrap()["standing"], "answering");
    drop(second.quit());
    drop(first.quit());
}

//= docs/browser.md#who-can-sign-in
//# The page therefore opens on any node that runs, even when the others are
//# gone.
#[test]
fn a_console_opens_while_no_shard_has_a_leader() {
    let dir = tempfile::tempdir().unwrap();
    // The other voter never runs, so that no majority elects a leader.
    let transport = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
    let peer = format!("2=127.0.0.1:9,{transport}");
    let (_console, addr, _) = opened(&["--peer", &peer], dir.path());
    sign_in(&addr, dir.path());
    let seen = overview(&addr);
    let shards = seen["shards"].as_array().unwrap();
    assert!(!shards.is_empty(), "{seen}");
    for shard in shards {
        assert_eq!(shard["replica"]["leader"], Value::Null, "{shard}");
        assert_eq!(shard["members"].as_array().unwrap().len(), 2, "{shard}");
    }
}

#[test]
fn a_console_tells_the_entry_for_http_that_is_over_tls() {
    let dir = tempfile::tempdir().unwrap();
    let _trusting = certified(dir.path());
    let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
    let mut options = vec!["--https", "127.0.0.1:0"];
    options.extend(["--https-cert", chain.to_str().unwrap()]);
    options.extend(["--https-key", key.to_str().unwrap()]);
    let node = dir.path().join("node");
    let (_console, addr, web) = opened(&options, &node);
    sign_in(&addr, &node);
    let edge = web.strip_prefix("https://").unwrap();
    let edge = edge.split(',').next().unwrap();
    let doors = &overview(&addr)["node"]["doors"];
    assert_eq!(doors, &json!({ "https": edge }));
}
