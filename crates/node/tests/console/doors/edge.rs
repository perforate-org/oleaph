//! A node that browsers reach over TLS with nothing in front of it.

use std::io::{Read as _, Write as _};

use super::Console;
use super::apps::http;
use super::postgres::{certified, encrypted};

#[test]
fn a_node_answers_over_tls_and_sends_there_whoever_comes_without() {
    let dir = tempfile::tempdir().unwrap();
    let mut trusting = certified(dir.path());
    trusting.alpn_protocols = vec![b"http/1.1".to_vec()];
    let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    args.extend(["--https", "127.0.0.1:0", "--http", "127.0.0.1:0"]);
    args.extend(["--https-cert", chain.to_str().unwrap()]);
    args.extend(["--https-key", key.to_str().unwrap()]);
    let console = Console::start(&args, &dir.path().join("node"));
    let calling = console.read(1);
    let (edge, plain) = calling
        .strip_prefix("calling apps over HTTP at https://")
        .and_then(|rest| rest.split_once(", and sending those there who ask http://"))
        .unwrap_or_else(|| panic!("calling: {calling:?}"));

    let mut stream = encrypted(edge, &trusting).unwrap();
    let asked = "GET /nowhere/shop/echo HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";
    stream.write_all(asked.as_bytes()).unwrap();
    let mut answer = Vec::new();
    // It may end without a word of TLS's own.
    let _read = stream.read_to_end(&mut answer);
    let answer = String::from_utf8(answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");

    let sent = http(plain, "GET", "/nowhere/shop/echo?arg=a", "");
    assert!(sent.starts_with("HTTP/1.1 308 "), "{sent}");
    let port = edge.rsplit(':').next().unwrap();
    let there = format!("location: https://oleaph:{port}/nowhere/shop/echo?arg=a\r\n");
    assert!(sent.contains(&there), "{sent}");
    drop(console.quit());
}
