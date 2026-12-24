//! Namespaces that share a shard, opened and erased from the console.

use std::path::Path;

use super::{Console, awaited, consensus_key_of, key_of, principal_of};

/// Has s`shard` believe the committee of its peer, whose lines are `peer`.
fn believe(console: &mut Console, dir: &Path, shard: u64, peer: &str) {
    let file = dir.join("amendment");
    let file = file.to_str().unwrap();
    let amendment = format!("shard {shard}\nserial 0\n{peer}\n");
    std::fs::write(file, &amendment).unwrap();
    let endorsement = console.ask(&format!("consent {file}"), 1);
    std::fs::write(file, format!("{amendment}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("amend {file}"), 1),
        format!("ok: s{shard} is on terms 1"),
        "believes its peer"
    );
}

#[test]
fn the_nodes_carry_what_opens_and_erases_a_namespace() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let member = format!(
        "member 1 127.0.0.1:7001 {} {} alice",
        key_of(dir),
        consensus_key_of(dir)
    );
    let steward = principal_of(dir);
    let charter = |name: &str, lines: &str| {
        let file = dir.join(name);
        std::fs::write(&file, format!("{lines}\n{member}\n")).unwrap();
        file.to_str().unwrap().to_owned()
    };
    let directory = charter("directory", &format!("shard 90\nsteward {steward}"));
    let shared = charter("shared", "shard 91\nshared 90");
    let args = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--bft",
        &directory,
        "--bft",
        &shared,
    ];
    let mut console = Console::start(&args, dir);
    // Each shard's lines: its peer line, and its one voter's.
    let vouchers = console.ask("vouchers", 4);
    let lines: Vec<_> = vouchers.lines().collect();
    let (of_directory, of_shared) = lines.split_at(2);
    believe(&mut console, dir, 90, &of_shared.join("\n"));
    believe(&mut console, dir, 91, &of_directory.join("\n"));

    assert_eq!(
        console.ask("tenant 90 open shop", 1),
        "error: no shard takes namespaces",
        "no shard named"
    );
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert_eq!(console.ask("tenant 90 open shop", 1), "ok", "opens");
    assert_eq!(
        console.ask("tenants 90", 1),
        format!("t1 shop s91 open {steward}"),
        "opened"
    );
    assert_eq!(console.ask("tenant 90 erase 1", 1), "ok", "erases");
    assert_eq!(
        console.ask("tenants 90", 1),
        format!("t1 shop s91 erasing {steward}"),
        "being erased"
    );
    // The shard runs both errands, and the directory hears of it.
    let left = awaited(&mut console, "errand", ("tenants 90", 1), |shown| {
        shown == "no namespace"
    });
    assert_eq!(left, "no namespace", "erased");
    assert_eq!(console.ask("tenant 90 open shop", 1), "ok", "opens");
    assert_eq!(
        console.ask("tenants 90", 1),
        format!("t2 shop s91 open {steward}"),
        "the name is free again"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_that_keeps_no_shared_shard_has_no_errands() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let mut console = Console::start(&args, dir.path());
    let answer = console.ask("after errand", 1);
    assert_eq!(answer, "ok: nothing to errand", "no round to wait for");
    assert!(console.quit().is_empty(), "nothing more");
}
