//! An archive, sent to by a node and restored from by another.

use std::process::Command;

use super::{Console, OLEAPH, SLOW_ROUNDS, ask_for};

/// What `oleaph archive` shows with `args`.
pub(super) fn archived(args: &[&str]) -> String {
    let output = Command::new(OLEAPH)
        .arg("archive")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// The last moment an archive gives back, which `shown` shows.
pub(super) fn archived_until(shown: &str) -> &str {
    let (_, until) = shown
        .trim()
        .split_once(" to ")
        .unwrap_or_else(|| panic!("a span of time: {shown}"));
    until
}

#[test]
fn an_archive_restores_as_a_new_cluster_as_of_a_moment() {
    let (old, new, archives) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = archives.path().join("all");
    let archive_arg = archive.to_str().unwrap();
    let start = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--archive",
        archive_arg,
    ];
    // A chunk that no object names.
    let stray = format!("{:016x}-{}", 0, "5".repeat(64));
    std::fs::create_dir_all(archive.join("held")).unwrap();
    std::fs::write(archive.join("held").join(&stray), "stray").unwrap();
    let mut first = Console::start(&[&start[..], &["--found"]].concat(), old.path());
    drop(ask_for(&mut first, "put apple red", 1, "ok at"));
    drop(ask_for(&mut first, "split m", 1, "ok"));
    drop(ask_for(&mut first, "put melon green", 1, "ok at"));
    // A round takes what was written before it, the next has the clocks of
    // the shards move past it.
    let rounds = |console: &mut Console| {
        for _ in 0..2 {
            assert_eq!(console.ask("after archive", 1), "ok: archive ran");
        }
    };
    rounds(&mut first);
    let shown = archived(&[archive_arg]);
    let then = archived_until(&shown);
    drop(ask_for(&mut first, "put apple brown", 1, "ok at"));
    drop(ask_for(&mut first, "del melon", 1, "ok at"));
    drop(ask_for(&mut first, "split t", 1, "ok"));
    // More than a base serves: a new one is sent, then checked.
    let big = format!("put big {}", "b".repeat(1 << 20));
    drop(ask_for(&mut first, &big, 1, "ok at"));
    rounds(&mut first);
    let checked = archive.join("check").join(format!("{:016x}", 1));
    assert!(
        first.rounds_within("archive", SLOW_ROUNDS, |_| std::fs::read_dir(&checked)
            .is_ok_and(|checks| checks.count() > 0)),
        "the new base is checked"
    );
    let marked = archive.join("gone").join(&stray);
    assert!(
        first.rounds_within("archive", SLOW_ROUNDS, |_| marked.exists()),
        "what nothing names is to go"
    );
    assert!(
        archived_until(&archived(&[archive_arg])) > then,
        "it goes on"
    );
    assert!(first.quit().is_empty(), "nothing more");

    let rewind = [
        "--id",
        "2",
        "--listen",
        "127.0.0.1:0",
        "--restore",
        archive_arg,
        "--at",
        then,
    ];
    let mixed = Command::new(OLEAPH)
        .args(["run", "--dir", new.path().to_str().unwrap()])
        .args(rewind)
        .args(["--archive", archive_arg])
        .output()
        .unwrap();
    let refused = String::from_utf8(mixed.stderr).unwrap();
    assert!(refused.contains("a new one"), "two logs in one: {refused}");
    let mut second = Console::start(&rewind, new.path());
    assert_eq!(ask_for(&mut second, "get apple", 1, "red"), "red", "then");
    assert_eq!(ask_for(&mut second, "get melon", 1, "green"), "green");
    assert_eq!(
        ask_for(&mut second, "shards", 2, "s1 [, m) at e1 in ns0 on n2"),
        "s1 [, m) at e1 in ns0 on n2\ns2 [m, ..) at e1 in ns0 on n2",
        "before the second split"
    );
    drop(ask_for(&mut second, "put kiwi brown", 1, "ok at"));
    assert!(second.quit().is_empty(), "nothing more");
    let mut again = Console::start(&rewind, new.path());
    assert_eq!(ask_for(&mut again, "get kiwi", 1, "brown"), "brown", "kept");
    assert!(again.quit().is_empty(), "nothing more");
}
