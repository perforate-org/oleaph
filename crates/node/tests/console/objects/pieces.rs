//! Large objects that lie in pieces, one with each node that offers room.

use std::collections::BTreeSet;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};

use super::{SECRET, answering, keeping, s3, seated};
use crate::{Console, ask_for, http_get, key_of, member_line, metrics_at};

/// The files under `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut left = vec![dir.to_owned()];
    let mut files = Vec::new();
    while let Some(next) = left.pop() {
        // There is none before the first file.
        for entry in std::fs::read_dir(next).into_iter().flatten() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                left.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    files
}

/// How many files of chunks each of the nodes in `dirs` keeps, once each has a
/// piece that no other does.
fn spread(dirs: &[PathBuf]) -> Option<Vec<usize>> {
    let found: Vec<Vec<PathBuf>> = dirs.iter().map(|dir| files(&dir.join("chunks"))).collect();
    let pieces: BTreeSet<&str> = found
        .iter()
        .filter_map(|files| files.iter().find_map(|file| file.extension()?.to_str()))
        .collect();
    (pieces.len() == dirs.len()).then(|| found.iter().map(Vec::len).collect())
}

/// Where a node may listen.
fn free() -> String {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap().to_string()
}

//= docs/storage.md#where-chunks-are-stored-in-a-cft-space
//# The leader picks a code by the number of such nodes
#[test]
fn a_large_object_outlives_two_of_the_six_nodes_that_keep_its_pieces() {
    let root = tempfile::tempdir().unwrap();
    let node = |id: usize| -> PathBuf { root.path().join(format!("n{id}")) };
    std::fs::create_dir_all(node(1)).unwrap();
    let first_dir = node(1).join("node");
    let listen = free();
    let peer = format!("1={listen},{}", key_of(&first_dir));
    let archive = root.path().join("archive");
    let offer = ["--room", "1", "--listen", &listen];
    let archived = ["--archive", archive.to_str().unwrap()];
    let (mut first, mut addr) = keeping(&node(1), &[&offer[..], &archived].concat());
    let addrs: Vec<String> = (2..=6).map(|_| free()).collect();
    let other = |id: usize| {
        let (own, at) = (id.to_string(), addrs[id - 2].as_str());
        let args = ["--id", &own, "--listen", at, "--peer", &peer, "--room", "1"];
        Console::start(&[&args[..], &archived].concat(), &node(id))
    };
    let mut others: Vec<Console> = Vec::new();
    for (id, at) in (2..).zip(&addrs) {
        others.push(other(id));
        let add = format!("add {id} {at} {}", key_of(&node(id)));
        let _added = ask_for(&mut first, &add, 1, "ok");
    }
    let is_seated = first.rounds_until("beat check", |first| {
        let coding = first.ask("rooms", 1);
        // Another answer says where the list of the keepers ends.
        let mut next = first.ask("dismiss 9", 1);
        while next != "error: n9 is no keeper" {
            next = first.read(1);
        }
        coding.starts_with("4+2 at layout ")
    });
    assert!(is_seated, "six are enough for 4+2");

    let long = "typst ".repeat(4000);
    let put = s3(&addr, ("PUT", "/notes/long.typ"), SECRET, &long);
    assert!(put.starts_with("HTTP/1.1 200 "), "{put}");
    let dirs: Vec<PathBuf> = std::iter::once(first_dir)
        .chain((2..=6).map(node))
        .collect();
    let is_spread = first.rounds_until("follow", |_| spread(&dirs).is_some());
    assert!(is_spread, "a piece each");
    // The replicas have the whole too when the put did not know the keepers
    // yet, or took long. Those that found nothing to do before look again in
    // an hour, or as they start.
    let mut is_alone = false;
    for _ in 0..5 {
        for (id, count) in (1..).zip(spread(&dirs).into_iter().flatten()) {
            match id {
                _ if count == 1 => {}
                1 => {
                    assert!(first.quit().is_empty(), "nothing more");
                    (first, addr) = answering(&node(1), &[&offer[..], &archived].concat());
                }
                _ => {
                    assert!(others.remove(id - 2).quit().is_empty(), "nothing more");
                    others.insert(id - 2, other(id));
                }
            }
        }
        // One that could not reach all the others, as they start too, looks
        // again in 10 seconds. It has 15.
        is_alone = first.rounds_within("follow", 150, |_| {
            spread(&dirs).is_some_and(|counts| counts.iter().all(|count| *count == 1))
        });
        if is_alone {
            break;
        }
    }
    let kept: Vec<Vec<PathBuf>> = dirs.iter().map(|dir| files(&dir.join("chunks"))).collect();
    assert!(is_alone, "and no more: {kept:?}");

    // Whichever of them the archive has it from makes it whole.
    let is_archived = first.rounds_until("archive", |_| {
        let is_it = |file: &PathBuf| std::fs::read(file).is_ok_and(|read| read == long.as_bytes());
        files(&archive).iter().any(is_it)
    });
    assert!(is_archived, "{:?}", files(&archive));

    // Two are gone, and their disks with them.
    for lost in others.drain(3..) {
        assert!(lost.quit().is_empty(), "nothing more");
    }
    for id in [5, 6] {
        std::fs::remove_dir_all(node(id)).unwrap();
    }
    let got = s3(&addr, ("GET", "/notes/long.typ"), SECRET, "");
    assert!(
        got.starts_with("HTTP/1.1 200 ") && got.ends_with(&long),
        "{got:.600}"
    );
    for console in others.into_iter().chain([first]) {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

/// The names of the files of chunks of the space 7 that the node in `dir`
/// keeps, as far as they say which part of the chunk it is.
fn parts(dir: &Path) -> Vec<String> {
    let files = files(&dir.join("chunks").join("7"));
    let names = files.iter().map(|file| file.file_name().unwrap());
    let part = |name: &str| name.split_once('.').map_or("", |(_, part)| part).to_owned();
    names.map(|name| part(name.to_str().unwrap())).collect()
}

//= docs/storage.md#where-chunks-are-stored-in-a-bft-space
//# Each member then cuts its own piece, and deletes the whole chunk once all
//# members have theirs.
#[test]
fn the_members_of_a_committee_keep_a_piece_each_of_a_large_object() {
    let root = tempfile::tempdir().unwrap();
    let node = |id: usize| -> PathBuf { root.path().join(format!("n{id}")) };
    let addrs: Vec<String> = (1..=4).map(|_| free()).collect();
    let mut lines = "shard 40\nspace 7 ledger\n".to_owned();
    for ((id, at), operator) in (1..).zip(&addrs).zip(["alice", "bob", "carol", "dave"]) {
        let dir = node(id);
        std::fs::create_dir_all(&dir).unwrap();
        let id = u64::try_from(id).unwrap();
        lines.push_str(&member_line(&dir, 40, at, (id, operator)));
    }
    let charter = root.path().join("ledger");
    std::fs::write(&charter, lines).unwrap();
    let charter = charter.to_str().unwrap().to_owned();
    let peer = format!("1={},{}", addrs[0], key_of(&node(1)));
    let other = |id: usize| {
        let own = id.to_string();
        let args = ["--id", &own, "--listen", &addrs[id - 1], "--peer", &peer];
        Console::start(&[&args[..], &["--bft", &charter]].concat(), &node(id))
    };
    let ledger = (addrs[0].clone(), charter.clone());
    let (mut first, addr) = seated(&node(1), &ledger, "ledger", &[]);
    let mut others: Vec<Console> = (2..=4).map(other).collect();
    for (id, at) in (1..).zip(&addrs).skip(1) {
        let add = format!("add {id} {at} {}", key_of(&node(id)));
        let mut added = String::new();
        // The first of them may come before the registry has a leader.
        let is_added = first.rounds_until("beat", |first| {
            added = first.ask(&add, 1);
            added.starts_with("ok")
        });
        assert!(is_added, "n{id}: {added}");
    }
    let long = "typst ".repeat(4000);
    let mut put = String::new();
    for (path, body) in [("/notes", ""), ("/notes/long.typ", long.as_str())] {
        let is_put = first.rounds_until("keep", |_| {
            put = s3(&addr, ("PUT", path), SECRET, body);
            put.starts_with("HTTP/1.1 200 ")
        });
        assert!(is_put, "{path}: {put}");
    }

    // Each was handed the whole. A node mends as it starts, and then once an
    // hour.
    for id in 2..=4 {
        assert!(others.remove(0).quit().is_empty(), "nothing more");
        others.push(other(id));
    }
    assert!(first.quit().is_empty(), "nothing more");
    let told = ["--metrics", "127.0.0.1:0"];
    let (mut again, anew) = seated(&node(1), &ledger, "ledger", &told);
    let metrics = metrics_at(&again);
    let mut found = Vec::new();
    // One that looked before the last of them had its piece looks again 10,
    // 30 and then 70 seconds after its start.
    let is_cut = again.rounds_until("follow", |_| {
        found = (1..=4).map(|id| parts(&node(id))).collect();
        (0..)
            .zip(&found)
            .all(|(at, parts)| *parts == [format!("2+2.{at}")])
    });
    assert!(is_cut, "a piece each, and no more: {found:?}");
    // It had the others show theirs, whether they had them by then or not.
    let mut page = String::new();
    let are_audited = again.rounds_until("follow", |_| {
        page = http_get(&metrics, "/metrics");
        (2..=4).all(|id| page.contains(&format!("oleaph_audits_total{{node=\"{id}\"")))
    });
    assert!(are_audited, "{page}");

    // One is gone, and its disk with it.
    assert!(others.remove(2).quit().is_empty(), "nothing more");
    std::fs::remove_dir_all(node(4)).unwrap();
    let mut got = String::new();
    let is_read = again.rounds_until("keep", |_| {
        got = s3(&anew, ("GET", "/notes/long.typ"), SECRET, "");
        got.starts_with("HTTP/1.1 200 ")
    });
    assert!(is_read && got.ends_with(&long), "{got:.200}");
    for console in others.into_iter().chain([again]) {
        assert!(console.quit().is_empty(), "nothing more");
    }
}
