//! Namespaces that share a shard, opened and erased from the console.

use std::path::Path;

use super::{Console, alone, awaited, client, key_of, once, principal_of};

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

/// A node with the keys in `dir`, which lets the clients of the transport
/// keys `clients` in. It keeps a directory of
/// namespaces, shard 90, and shard 91, which they share, each believing the
/// other's committee: each may use 100 units of it in a second, and none is
/// spare. The charters of the two come with it.
fn landlord(dir: &Path, clients: &[String]) -> (Console, [String; 2]) {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap().to_string();
    let charter = |name: &str, shard: u64, lines: &str| {
        let file = dir.join(name);
        let member = alone(dir, shard, &listen);
        std::fs::write(&file, format!("shard {shard}\n{lines}\n{member}")).unwrap();
        file.to_str().unwrap().to_owned()
    };
    let steward = format!("steward {}", principal_of(dir));
    let directory = charter("directory", 90, &steward);
    let shared = charter("shared", 91, "shared 90 100 0");
    let mut args = vec!["--id", "1", "--listen", &listen];
    args.extend(["--bft", &directory, "--bft", &shared]);
    args.extend(clients.iter().flat_map(|key| ["--client", key]));
    // Held until now, so that no test beside this one takes the port.
    drop(socket);
    let mut console = Console::start(&args, dir);
    // Each shard's lines: its peer line, and its one voter's.
    let vouchers = console.ask("vouchers", 4);
    let lines: Vec<_> = vouchers.lines().collect();
    let (of_directory, of_shared) = lines.split_at(2);
    believe(&mut console, dir, 90, &of_shared.join("\n"));
    believe(&mut console, dir, 91, &of_directory.join("\n"));
    (console, [directory, shared])
}

#[test]
fn whoever_opens_a_namespace_reads_and_writes_it_alone() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &bob].map(|dir| key_of(dir.path()));
    let (mut console, [directory, shared]) = landlord(node.path(), &keys);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");

    let joins = |who: &tempfile::TempDir, args: &[&str]| -> Vec<String> {
        let dir = who.path().to_str().unwrap();
        let joins = ["--dir", dir, "--charter", &directory, "--charter", &shared];
        [&joins[..], args]
            .concat()
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    let lodge = |who, verb, name| {
        let args = joins(who, &[verb, name]);
        once(
            "namespace",
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    };
    // What `who` is shown of `ops` on the namespace `name`.
    let ask = |who, name, ops: &[&str]| {
        let args = joins(who, &[&["--namespace", name], ops].concat());
        client(&args.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let opened = |name| (true, format!("ok: {name} is open"));
    assert_eq!(lodge(&ann, "open", "shop"), opened("shop"));
    assert_eq!(lodge(&bob, "open", "game"), opened("game"));
    let taken = (false, "oleaph: the name is taken".to_owned());
    assert_eq!(lodge(&bob, "open", "shop"), taken);

    let starts = |(who, name, ops): (_, _, &[&str]), with: &str| {
        let (_, shown) = ask(who, name, ops);
        assert!(shown.starts_with(with), "{name} {ops:?}: {shown}");
    };
    let hers = ["put", "a", "apple", "put", "b", "box"];
    starts((&ann, "shop", &hers), "committed at");
    starts((&bob, "game", &["put", "a", "axe"]), "committed at");
    let both = ["get", "a", "get", "b"];
    starts((&ann, "shop", &both), "a = apple\nb = box\n");
    starts((&bob, "game", &both), "a = axe\nb = (none)\n");

    // Not his to write to, nor to erase.
    let stolen = "refused: the shard does not let the sender write this";
    starts((&bob, "shop", &["put", "a", "stolen"]), stolen);
    // Nor may she write more than her share, and all that is spare.
    let long = "x".repeat(110 << 10);
    let much = "refused: the namespace used its share of the shard for this second";
    starts((&ann, "shop", &["put", "a", &long]), much);
    assert_eq!(lodge(&bob, "erase", "shop"), taken);
    starts((&ann, "shop", &both), "a = apple\nb = box\n");

    let erased = (true, "ok: shop is erased".to_owned());
    assert_eq!(lodge(&ann, "erase", "shop"), erased);
    let (found, why) = ask(&ann, "shop", &both);
    assert!(!found, "gone: {why}");
    starts((&bob, "game", &both), "a = axe\nb = (none)\n");
}

#[test]
fn the_nodes_carry_what_opens_and_erases_a_namespace() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let steward = principal_of(dir);
    let (mut console, _charters) = landlord(dir, &[]);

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
fn a_node_with_no_shared_shard_and_no_charter_has_no_errands_nor_records() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let mut console = Console::start(&args, dir.path());
    let answer = console.ask("after errand", 1);
    assert_eq!(answer, "ok: nothing to errand", "no round to wait for");
    let recorded = console.ask("after record", 1);
    assert_eq!(recorded, "ok: nothing to record", "it has no charter");
    assert!(console.quit().is_empty(), "nothing more");
}
