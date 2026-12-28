//! Buckets of objects, put and got over S3 from inside a node.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::UdpSocket;
use std::path::Path;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use super::archive::{archived, archived_until, chartered, past, rewound};
use super::{
    ANSWER_TIMEOUT, Console, SLOW_ROUNDS, amend, ask_for, http_get, key_of, metrics_at,
    principal_of,
};

#[path = "objects/kept.rs"]
mod kept;
#[path = "objects/pieces.rs"]
mod pieces;

/// The access key the node takes, and its secret.
pub(super) const KEY: &str = "NODETESTKEY";
/// Another it may take, for another space, with the same secret.
const LEDGER_KEY: &str = "LEDGERTESTKEY";
pub(super) const SECRET: &str = "0123456789abcdef0123";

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
pub(super) fn s3(addr: &str, request: (&str, &str), secret: &str, body: &str) -> String {
    signed(addr, request, (KEY, secret), body)
}

/// The same, signed by `secret` of the access key `id`.
fn signed(
    addr: &str,
    (method, path): (&str, &str),
    (id, secret): (&str, &str),
    body: &str,
) -> String {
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
        "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nx-amz-content-sha256: {digest}\r\nx-amz-date: {at}\r\nauthorization: AWS4-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={signature}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// A node in `dir`, started with `args` too, and where it answers S3
/// requests.
pub(super) fn answering(dir: &Path, args: &[&str]) -> (Console, String) {
    let keys = dir.join("s3.keys");
    std::fs::write(&keys, format!("# the tests\n{KEY} default {SECRET}\n")).unwrap();
    let own = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--s3",
        "127.0.0.1:0",
    ];
    let keyed = ["--s3-keys", keys.to_str().unwrap()];
    let console = Console::start(&[&own[..], &keyed, args].concat(), &dir.join("node"));
    let answering = console.read(1);
    let addr = answering
        .strip_prefix("answering S3 requests at http://")
        .unwrap_or_else(|| panic!("answering: {answering:?}"))
        .to_owned();
    (console, addr)
}

/// The same, which founds a cluster and keeps a bucket, `notes`.
pub(super) fn keeping(dir: &Path, args: &[&str]) -> (Console, String) {
    let (mut console, addr) = answering(dir, &[&["--found"], args].concat());
    making(&mut console, &addr);
    (console, addr)
}

/// Has the cluster that `console` founded and that answers at `addr` keep a
/// bucket, `notes`.
pub(super) fn making(console: &mut Console, addr: &str) {
    // The cluster takes writes once its shard has a leader.
    let mut made = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            made = s3(addr, ("PUT", "/notes"), SECRET, "");
            made.starts_with("HTTP/1.1 200 ")
        }),
        "{made}"
    );
}

#[test]
fn a_node_keeps_objects_in_a_space_s3_clients_reach() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = keeping(dir.path(), &[]);
    let addr = addr.as_str();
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
    // What the bucket holds lies in the space's keys.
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

#[test]
fn a_node_tells_of_the_chunks_no_node_has() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = keeping(dir.path(), &[]);
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            put = s3(&addr, ("PUT", "/notes/long.typ"), SECRET, &long);
            put.starts_with("HTTP/1.1 200 ")
        }),
        "{put}"
    );
    assert!(console.quit().is_empty(), "nothing more");
    // Its disk loses the one copy there is.
    std::fs::remove_dir_all(dir.path().join("node").join("chunks")).unwrap();
    let (mut again, _addr) = answering(dir.path(), &["--metrics", "127.0.0.1:0"]);
    let metrics = metrics_at(&again);
    let mut page = String::new();
    assert!(
        again.rounds_within("follow", SLOW_ROUNDS, |_| {
            page = http_get(&metrics, "/metrics");
            page.contains("oleaph_chunks_lacking 1\n")
        }),
        "{page}"
    );
    assert!(again.quit().is_empty(), "nothing more");
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# `dismiss <id>` gives up a node that is gone for good
#[test]
fn a_node_that_offers_room_is_a_keeper_until_it_is_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    let offer = ["--found", "--room", "500", "--place", "tokyo/tokyo-1"];
    let (mut console, _) = answering(dir.path(), &offer);
    let keeper = "n1 500 GiB in tokyo/tokyo-1: 0 seats";
    assert!(
        console.rounds_until("beat", |console| {
            // One alone is too few to share pieces out.
            assert_eq!(console.ask("rooms", 1), "whole at layout 0");
            // Another answer says where the list ends.
            let next = console.ask("dismiss 9", 1);
            next == keeper && console.read(1) == "error: n9 is no keeper"
        }),
        "recorded"
    );
    let gone = "ok: n1 keeps nothing any more";
    assert_eq!(console.ask("dismiss 1", 1), gone);
    assert_eq!(console.ask("dismiss 1", 1), "error: n1 is no keeper");
    assert_eq!(console.ask("rooms", 1), "whole at layout 0");
}

#[test]
fn nodes_that_offer_room_are_seated_once_there_are_enough() {
    let root = tempfile::tempdir().unwrap();
    let node = |id: u64| root.path().join(format!("n{id}"));
    let free = || {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().to_string()
    };
    std::fs::create_dir_all(node(1)).unwrap();
    let listen = free();
    let peer = format!("1={listen},{}", key_of(&node(1).join("node")));
    let offer = ["--room", "1", "--listen", &listen];
    let (mut first, _) = keeping(&node(1), &offer);
    let mut others = Vec::new();
    for id in 2..=3 {
        let (own, at) = (id.to_string(), free());
        let args = [
            "--id", &own, "--listen", &at, "--peer", &peer, "--room", "1",
        ];
        others.push(Console::start(&args, &node(id)));
        let add = format!("add {id} {at} {}", key_of(&node(id)));
        let _added = ask_for(&mut first, &add, 1, "ok");
    }
    let mut shown = Vec::new();
    let is_seated = first.rounds_within("beat", 40, |first| {
        shown = vec![first.ask("rooms", 1)];
        // Another answer says where the list of the keepers ends.
        shown.push(first.ask("dismiss 9", 1));
        while shown.last().unwrap() != "error: n9 is no keeper" {
            shown.push(first.read(1));
        }
        let _end = shown.pop();
        shown[0] != "whole at layout 0"
    });
    assert!(is_seated, "{shown:?}");
    assert!(shown[0].ends_with(" at layout 1"), "{shown:?}");
    assert_eq!(shown[1..].len(), 3);
    for keeper in &shown[1..] {
        assert!(keeper.ends_with(": 256 seats"), "in each group: {shown:?}");
    }
    for console in others.into_iter().chain([first]) {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

#[test]
fn a_backup_holds_the_large_objects() {
    let (old, new, bare, backups) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (mut first, addr) = keeping(old.path(), &[]);
    // Its body lies in chunks beside the shard.
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    assert!(
        first.rounds_until("keep", |_| {
            put = s3(&addr, ("PUT", "/notes/long.typ"), SECRET, &long);
            put.starts_with("HTTP/1.1 200 ")
        }),
        "{put}"
    );
    let backup = backups.path().join("monday");
    let named = backup.to_str().unwrap();
    let written = first.ask(&format!("backup {named}"), 1);
    assert!(written.starts_with("ok: "), "{written}");
    assert!(written.ends_with(named), "nothing missing: {written}");
    let removed = s3(&addr, ("DELETE", "/notes/long.typ"), SECRET, "");
    assert!(removed.starts_with("HTTP/1.1 204 "), "{removed}");
    assert!(first.quit().is_empty(), "nothing more");

    let (mut second, again) = answering(new.path(), &["--restore", named]);
    let mut got = String::new();
    assert!(
        second.rounds_until("keep", |_| {
            got = s3(&again, ("GET", "/notes/long.typ"), SECRET, "");
            got.starts_with("HTTP/1.1 200 ")
        }),
        "{got:.200}"
    );
    assert!(got.ends_with(&long), "{got:.200}");
    assert!(second.quit().is_empty(), "nothing lost, nothing more");

    // One written before backups held them says what it lacks.
    std::fs::remove_dir_all(backup.join("chunks")).unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--restore", named];
    let third = Console::start(&args, bare.path());
    let lacking = third.read(1);
    assert!(lacking.ends_with("which the backup lacks"), "{lacking}");
    assert!(
        !backup.join("chunks").exists(),
        "the backup stays as it was"
    );
    assert!(third.quit().is_empty(), "nothing more");
}

#[test]
fn a_bucket_holds_the_archive_of_another_cluster_and_its_objects() {
    let (buckets, old, new) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (kept, store) = keeping(buckets.path(), &[]);
    let archive = format!("http://{store}/notes/db");
    let key = buckets.path().join("archive.key");
    std::fs::write(&key, format!("{KEY} {SECRET}\n")).unwrap();
    let seal = sealing(buckets.path());
    let opened_by = [
        "--archive-keys",
        key.to_str().unwrap(),
        "--archive-seal",
        &seal,
    ];
    let sending = [&["--archive", &archive], &opened_by[..]].concat();
    let (mut first, addr) = keeping(old.path(), &sending);
    drop(ask_for(&mut first, "put apple red", 1, "ok at"));
    // Its body lies in chunks beside the shard.
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    assert!(
        first.rounds_until("keep", |_| {
            put = s3(&addr, ("PUT", "/notes/long.typ"), SECRET, &long);
            put.starts_with("HTTP/1.1 200 ")
        }),
        "{put}"
    );
    for _ in 0..2 {
        assert_eq!(first.ask("after archive", 1), "ok: archive ran");
    }
    let mut shown = String::new();
    assert!(
        first.rounds_within("archive", SLOW_ROUNDS, |_| {
            shown = archived(&[&[archive.as_str()], &opened_by[..]].concat());
            shown.contains(" to ")
        }),
        "a span of time: {shown}"
    );
    let then = archived_until(&shown);
    drop(ask_for(&mut first, "put apple brown", 1, "ok at"));
    let removed = s3(&addr, ("DELETE", "/notes/long.typ"), SECRET, "");
    assert!(removed.starts_with("HTTP/1.1 204 "), "{removed}");
    assert!(first.quit().is_empty(), "nothing more");

    let rewinding = [&["--restore", &archive, "--at", then], &opened_by[..]].concat();
    let (mut second, again) = answering(new.path(), &rewinding);
    assert_eq!(ask_for(&mut second, "get apple", 1, "red"), "red", "then");
    let got = s3(&again, ("GET", "/notes/long.typ"), SECRET, "");
    assert!(
        got.starts_with("HTTP/1.1 200 ") && got.ends_with(&long),
        "{got:.200}"
    );
    assert!(second.quit().is_empty(), "nothing lost, nothing more");
    assert!(kept.quit().is_empty(), "nothing more");
}

/// A file in `dir` of a key that seals an archive.
pub(super) fn sealing(dir: &Path) -> String {
    let seal = dir.join("archive.seal");
    std::fs::write(&seal, "5e".repeat(32)).unwrap();
    seal.to_str().unwrap().to_owned()
}

/// The node that keeps its keys in `dir`, seated by `charter`, started with
/// `args` too, and where it answers the S3 requests of `space`.
pub(super) fn seated(
    dir: &Path,
    (listen, charter): &(String, String),
    space: &str,
    args: &[&str],
) -> (Console, String) {
    let keys = dir.join("s3.keys");
    std::fs::write(&keys, format!("{KEY} {space} {SECRET}\n")).unwrap();
    let own = ["--id", "1", "--listen", listen, "--bft", charter, "--found"];
    let s3 = ["--s3", "127.0.0.1:0", "--s3-keys", keys.to_str().unwrap()];
    let console = Console::start(&[&own[..], &s3, args].concat(), dir);
    let answering = console.read(1);
    let addr = answering.strip_prefix("answering S3 requests at http://");
    let addr = addr.unwrap_or_else(|| panic!("nothing else to say: {answering:?}"));
    (console, addr.to_owned())
}

#[test]
fn a_bft_space_starts_again_with_its_large_objects() {
    let (old, new, states) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = states.path().join("archive");
    let seal = sealing(states.path());
    let archive = [archive.to_str().unwrap(), "--archive-seal", &seal];
    let ledger = states.path().join("ledger");
    let ledger = chartered(old.path(), &ledger, "shard 40\nspace 7 ledger\n");
    let (mut first, addr) = seated(
        old.path(),
        &ledger,
        "ledger",
        &[&["--archive"], &archive[..]].concat(),
    );
    // Its body lies in chunks beside the shard.
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    for (path, body) in [("/notes", ""), ("/notes/long.typ", long.as_str())] {
        assert!(
            first.rounds_until("keep", |_| {
                put = s3(&addr, ("PUT", path), SECRET, body);
                put.starts_with("HTTP/1.1 200 ")
            }),
            "{path}: {put}"
        );
    }
    let before = past(&mut first, &archive, "");
    let then = past(&mut first, &archive, &before);
    let removed = s3(&addr, ("DELETE", "/notes/long.typ"), SECRET, "");
    assert!(removed.starts_with("HTTP/1.1 204 "), "{removed}");
    let _until = past(&mut first, &archive, &then);
    assert!(first.quit().is_empty(), "nothing more");

    let restored = rewound(&archive, &ledger.1, &then, states.path());
    assert!(!restored.contains("lacks"), "{restored}");
    let lines = format!("shard 41\nspace 8 again\n{restored}");
    let again = chartered(new.path(), &states.path().join("again"), &lines);
    let (mut second, anew) = seated(new.path(), &again, "again", &[]);
    let mut got = String::new();
    assert!(
        second.rounds_until("keep", |_| {
            got = s3(&anew, ("GET", "/notes/long.typ"), SECRET, "");
            got.starts_with("HTTP/1.1 200 ")
        }),
        "{got:.200}"
    );
    assert!(got.ends_with(&long), "{got:.200}");
    assert!(second.quit().is_empty(), "nothing more");

    // It keeps them itself from then on, and asks for them no more.
    let beside = std::fs::read_dir(states.path()).unwrap();
    let beside = beside.map(|entry| entry.unwrap().path());
    let stashed: Vec<_> = beside
        .filter(|path| path.extension().is_some_and(|end| end == "chunks"))
        .collect();
    assert_eq!(stashed.len(), 1, "{stashed:?}");
    std::fs::remove_dir_all(&stashed[0]).unwrap();
    let (mut third, moved) = seated(new.path(), &again, "again", &[]);
    assert!(
        third.rounds_until("keep", |_| {
            got = s3(&moved, ("GET", "/notes/long.typ"), SECRET, "");
            got.starts_with("HTTP/1.1 200 ")
        }),
        "{got:.200}"
    );
    assert!(got.ends_with(&long), "{got:.200}");
    assert!(third.quit().is_empty(), "nothing missing, nothing more");
}

#[test]
fn large_objects_move_into_a_bft_space_with_their_keys() {
    let (dir, states) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ledger = states.path().join("ledger");
    let ledger = chartered(dir.path(), &ledger, "shard 40\nspace 7 ledger\n");
    let keys = states.path().join("s3.keys");
    let both = format!("{KEY} default {SECRET}\n{LEDGER_KEY} ledger {SECRET}\n");
    std::fs::write(&keys, both).unwrap();
    let own = ["--id", "1", "--listen", &ledger.0, "--bft", &ledger.1];
    let s3_at = ["--s3", "127.0.0.1:0", "--s3-keys", keys.to_str().unwrap()];
    let args = [&own[..], &s3_at, &["--found"]].concat();
    let mut console = Console::start(&args, dir.path());
    let addr = console.read(1);
    let addr = addr
        .strip_prefix("answering S3 requests at http://")
        .unwrap();
    // Its body lies in chunks beside the shard, and not in its keys.
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    for (path, body) in [("/notes", ""), ("/notes/long.typ", long.as_str())] {
        assert!(
            console.rounds_until("keep", |_| {
                put = s3(addr, ("PUT", path), SECRET, body);
                put.starts_with("HTTP/1.1 200 ")
            }),
            "{path}: {put}"
        );
    }
    let kept = |space: &str| dir.path().join("chunks").join(space).is_dir();
    assert!(kept("0") && !kept("7"), "in the default space alone");
    drop(ask_for(&mut console, "operator", 1, "ok: "));
    let operator = principal_of(dir.path());
    console.after("record");
    let objects = "objects/..objects0";
    let feed = format!("feed {operator} 0 {objects}");
    amend(&mut console, dir.path(), 0, &feed);
    let moved = console.ask(&format!("move default {objects} into ledger"), 1);
    assert!(
        moved.starts_with("ok: ") && moved.contains("; moved, "),
        "{moved}"
    );
    let gone = s3(addr, ("GET", "/notes/long.typ"), SECRET, "");
    assert!(gone.starts_with("HTTP/1.1 404 "), "{gone:.200}");
    let mut got = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            got = signed(addr, ("GET", "/notes/long.typ"), (LEDGER_KEY, SECRET), "");
            got.starts_with("HTTP/1.1 200 ")
        }),
        "{got:.200}"
    );
    assert!(got.ends_with(&long), "{got:.200}");
    assert!(kept("7"), "beside the ledger's shard");
    assert!(console.quit().is_empty(), "nothing more");
}
