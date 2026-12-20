//! Buckets of objects, put and got over S3 from inside a node.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use super::{ANSWER_TIMEOUT, Console};

/// The access key the node takes, and its secret.
const KEY: &str = "NODETESTKEY";
const SECRET: &str = "0123456789abcdef0123";

/// `bytes` in lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").unwrap();
        out
    })
}

/// The HMAC-SHA256 of `message` under `key`.
fn mac(key: &[u8], message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The moment the entry point at `addr` says it is, as its `date`
/// header writes it, in the form of `x-amz-date`, and its day: a request
/// is signed near the node's clock.
fn stamp(addr: &str) -> (String, String) {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET / HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    let date = response
        .lines()
        .find_map(|line| line.strip_prefix("date: "))
        .unwrap_or_else(|| panic!("no date: {response}"));
    // `Sun, 20 Dec 2026 10:30:00 GMT`.
    let words: Vec<&str> = date.split_whitespace().collect();
    let [_, day, month, year, time, "GMT"] = words.as_slice() else {
        panic!("date: {date}");
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .zip(1_u8..)
    .find_map(|(name, number)| (name == month).then_some(number))
    .unwrap_or_else(|| panic!("month: {date}"));
    let ymd = format!("{year}{month:02}{day:0>2}");
    (format!("{ymd}T{}Z", time.replace(':', "")), ymd)
}

/// Sends `method` of `path` to the S3 entry point at `addr` with `body`,
/// signed by `secret` of [`KEY`]: the whole response.
fn s3(addr: &str, (method, path): (&str, &str), secret: &str, body: &str) -> String {
    let (at, day) = stamp(addr);
    let digest = hex(&Sha256::digest(body.as_bytes()));
    let scope = format!("{day}/auto/s3/aws4_request");
    let canonical = format!(
        "{method}\n{path}\n\nhost:{addr}\nx-amz-content-sha256:{digest}\nx-amz-date:{at}\n\nhost;x-amz-content-sha256;x-amz-date\n{digest}"
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{at}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let key = ["auto", "s3", "aws4_request"].into_iter().fold(
        mac(format!("AWS4{secret}").as_bytes(), &day),
        |key, part| mac(&key, part),
    );
    let signature = hex(&mac(&key, &to_sign));
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nx-amz-content-sha256: {digest}\r\nx-amz-date: {at}\r\nauthorization: AWS4-HMAC-SHA256 Credential={KEY}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={signature}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn a_node_keeps_objects_in_a_namespace_s3_clients_reach() {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("s3.keys");
    std::fs::write(&keys, format!("# the tests\n{KEY} default {SECRET}\n")).unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--s3",
            "127.0.0.1:0",
            "--s3-keys",
            keys.to_str().unwrap(),
            "--found",
        ],
        &dir.path().join("node"),
    );
    let answering = console.read(1);
    let addr = answering
        .strip_prefix("answering S3 requests at http://")
        .unwrap_or_else(|| panic!("answering: {answering:?}"))
        .to_owned();
    let addr = addr.as_str();
    // The cluster takes writes once its shard has a leader.
    let mut made = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            made = s3(addr, ("PUT", "/notes"), SECRET, "");
            made.starts_with("HTTP/1.1 200 ")
        }),
        "{made}"
    );
    let put = s3(addr, ("PUT", "/notes/plan.typ"), SECRET, "= Plan");
    assert!(put.starts_with("HTTP/1.1 200 "), "{put}");
    let got = s3(addr, ("GET", "/notes/plan.typ"), SECRET, "");
    assert!(
        got.starts_with("HTTP/1.1 200 ") && got.ends_with("\r\n\r\n= Plan"),
        "{got}"
    );
    let listed = s3(addr, ("GET", "/notes"), SECRET, "");
    assert!(listed.contains("<Key>plan.typ</Key>"), "{listed}");
    let forged = s3(
        addr,
        ("GET", "/notes/plan.typ"),
        "not the secret at all",
        "",
    );
    assert!(
        forged.starts_with("HTTP/1.1 403 ") && forged.contains("SignatureDoesNotMatch"),
        "{forged}"
    );
    // What the bucket holds lies in the namespace's keys.
    let kept = console.ask("get objects/notes/k/plan.typ", 1);
    assert!(
        kept.contains("= Plan") && !kept.starts_with("error"),
        "{kept}"
    );
    // A body longer than an entry keeps lies in chunks beside the shard,
    // once the node has reported where its replica is.
    let long = "typst ".repeat(4000);
    let mut put_long = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            put_long = s3(addr, ("PUT", "/notes/long.typ"), SECRET, &long);
            put_long.starts_with("HTTP/1.1 200 ")
        }),
        "{put_long}"
    );
    let got_long = s3(addr, ("GET", "/notes/long.typ"), SECRET, "");
    assert!(
        got_long.starts_with("HTTP/1.1 200 ") && got_long.ends_with(&long),
        "{got_long:.200}"
    );
    assert!(
        dir.path().join("node").join("chunks").join("0").is_dir(),
        "kept in the node's directory"
    );
    assert!(console.quit().is_empty(), "nothing more");
}
