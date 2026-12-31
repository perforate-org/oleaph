//! An archive, sent to by a node and restored from by another.

use std::cell::Cell;
use std::net::UdpSocket;
use std::path::Path;
use std::process::Command;

use super::apps::{WEB_GUEST, http, http_until, on_ledger, padded, registered_committee_with};
use super::{
    Console, OLEAPH, alone, ask_for, client, http_get, key_of, member_line, metrics_at, once,
    split_ledger,
};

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

//= docs/backup.md#watch-the-archive
//# The database keeps running when the archive fails.
//= docs/backup.md#watch-the-archive
//# it stands still when rounds fail or hang
#[test]
fn a_node_tells_how_its_archiving_goes() {
    let (dir, archives) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let archive = archives.path().join("all");
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--metrics",
            "127.0.0.1:0",
            "--archive",
            archive.to_str().unwrap(),
            "--found",
        ],
        dir.path(),
    );
    let addr = metrics_at(&console);
    let sample = |name: &str| {
        let page = http_get(&addr, "/metrics");
        let value = page.lines().find_map(|line| line.strip_prefix(name));
        let value = value.unwrap_or_else(|| panic!("{name} in {page}"));
        value.trim().parse::<u64>().unwrap()
    };
    let sent = "oleaph_archive_sent_timestamp_seconds";
    // A round before the node leads its shard has nothing to send, and sends
    // all of it.
    assert!(
        console.rounds_until("archive", |_| archive.exists() && sample(sent) > 0),
        "a round sends"
    );
    // A file where the archive's folder was: nothing can be written. A round
    // that goes on meanwhile may make the folder anew.
    let is_file = (0..100).any(|nth| {
        std::fs::rename(&archive, archives.path().join(format!("aside{nth}"))).unwrap();
        std::fs::write(&archive, "").is_ok()
    });
    assert!(is_file, "the folder comes back each time");
    // It says what failed, a line each, before the round that was waited for.
    let mut round = || {
        let mut told = vec![console.ask("after archive", 1)];
        while told
            .last()
            .is_some_and(|line| line.starts_with("archive: "))
        {
            told.push(console.read(1));
        }
        assert_eq!(told.pop().as_deref(), Some("ok: archive ran"));
        told
    };
    assert!(!round().is_empty(), "a round fails, or a check");
    assert!(sample("oleaph_archive_rounds_total{result=\"failed\"}") > 0);
    let last = sample(sent);
    // The next may say that a check fails again, or nothing new.
    drop(round());
    assert_eq!(sample(sent), last, "it stands still");
}

//= docs/backup.md#backup-and-restore
//# you can start a new cluster as things were at any moment it covers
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
    let release = archive.join("release");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(release.join(env!("CARGO_PKG_VERSION")), "").unwrap();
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
        first.rounds_until("archive", |_| std::fs::read_dir(&checked)
            .is_ok_and(|checks| checks.count() > 0)),
        "the new base is checked"
    );
    let marked = archive.join("gone").join(&stray);
    assert!(
        first.rounds_until("archive", |_| marked.exists()),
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
        ask_for(&mut second, "shards", 2, "s1 [, m) at e1 in sp0 on n2"),
        "s1 [, m) at e1 in sp0 on n2\ns2 [m, ..) at e1 in sp0 on n2",
        "before the second split"
    );
    drop(ask_for(&mut second, "put kiwi brown", 1, "ok at"));
    assert!(second.quit().is_empty(), "nothing more");
    let mut again = Console::start(&rewind, new.path());
    assert_eq!(ask_for(&mut again, "get kiwi", 1, "brown"), "brown", "kept");
    assert!(again.quit().is_empty(), "nothing more");
}

/// The log of a shard says only that an app was called, and which version it
/// ran is what the shard was then. The restoring process has none of them.
#[test]
fn an_archive_plays_the_calls_of_apps_with_the_versions_of_then() {
    let (old, new, archives) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = archives.path().join("all");
    let archive_arg = archive.to_str().unwrap();
    let start = |id, more: &[&str], dir: &Path| {
        let ports = ["--listen", "127.0.0.1:0", "--http", "127.0.0.1:0"];
        let console = Console::start(&[&["--id", id], &ports[..], more].concat(), dir);
        let calling = console.read(1);
        let addr = calling.strip_prefix("calling apps over HTTP at http://");
        let addr = addr.unwrap_or_else(|| panic!("calling: {calling:?}"));
        (console, addr.to_owned())
    };
    let (mut first, addr) = start("1", &["--archive", archive_arg, "--found"], old.path());
    // The bases come before any app does.
    assert!(
        first.rounds_until("archive", |_| !archived(&[archive_arg])
            .starts_with("nothing")),
        "a round sends"
    );
    let later = archives.path().join("later.wasm");
    std::fs::write(&later, padded(10)).unwrap();
    for (version, count) in [(WEB_GUEST, 1), (later.to_str().unwrap(), 2)] {
        let install = format!("install default site {version}");
        drop(ask_for(&mut first, &install, 1, "ok: "));
        let hello = (addr.as_str(), "GET", "/default/site/");
        drop(http_until(&mut first, hello, "HTTP/1.1 200 "));
        assert_eq!(first.ask("after keep", 1), "ok: keep ran", "it runs");
        let added = http(&addr, "POST", "/default/site/count", "");
        assert!(added.ends_with(&format!("\r\n\r\n{count}")), "{added}");
    }
    for _ in 0..2 {
        assert_eq!(first.ask("after archive", 1), "ok: archive ran");
    }
    let shown = archived(&[archive_arg]);
    let then = archived_until(&shown);
    assert!(first.quit().is_empty(), "nothing more");

    let restore = ["--restore", archive_arg, "--at", then];
    let (mut second, again) = start("2", &restore, new.path());
    let count = (again.as_str(), "GET", "/default/site/count");
    let counted = http_until(&mut second, count, "HTTP/1.1 200 ");
    assert!(counted.ends_with("\r\n\r\n2"), "{counted}");
    assert!(second.quit().is_empty(), "nothing more");
}

/// Runs archive rounds until `archive` gives s40 back past `moment`, and
/// says until when.
pub(super) fn past(console: &mut Console, archive: &[&str], moment: &str) -> String {
    shard_past(console, archive, ("s40", moment))
}

/// As [`past`] does, of the BFT shard `shard`.
pub(super) fn shard_past(
    console: &mut Console,
    archive: &[&str],
    (shard, moment): (&str, &str),
) -> String {
    let named = format!("{shard} (bft)");
    for _ in 0..20 {
        let ran = console.ask("after archive", 1);
        assert_eq!(ran, "ok: archive ran", "a round");
        let shown = archived(archive);
        let line = shown.lines().find(|line| line.starts_with(&named));
        let until = line.map_or("", archived_until).to_owned();
        if until.as_str() > moment {
            return until;
        }
    }
    panic!("the archive does not go on");
}

/// The shard that the lines of a charter, which say so first, name.
fn shard_of(lines: &str) -> u64 {
    let id = lines.split_whitespace().nth(1);
    id.and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("names a shard: {lines}"))
}

/// Writes at `path` the charter of `lines` whose one member is the node that
/// keeps its keys in `dir`: where that listens, and the path.
pub(super) fn chartered(dir: &Path, path: &Path, lines: &str) -> (String, String) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap().to_string();
    let member = alone(dir, shard_of(lines), &listen);
    std::fs::write(path, format!("{lines}{member}")).unwrap();
    (listen, path.to_str().unwrap().to_owned())
}

/// As [`rewound`], with `more` arguments: what it says, and whether it was done.
pub(super) fn rewind(
    archive: &[&str],
    charter: &str,
    (at, to): (&str, &Path),
    more: &[&str],
) -> (bool, String) {
    let done = Command::new(OLEAPH)
        .arg("rewind")
        .args(archive)
        .args(["--charter", charter, "--at", at])
        .args(["--to", to.to_str().unwrap()])
        .args(more)
        .output()
        .unwrap();
    let said = if done.status.success() {
        done.stdout
    } else {
        done.stderr
    };
    (done.status.success(), String::from_utf8(said).unwrap())
}

/// What the shard of the charter at `charter` was at `at`, as `archive` has
/// it, written to `to`: the lines a new charter starts from it with.
pub(super) fn rewound(archive: &[&str], charter: &str, at: &str, to: &Path) -> String {
    let (done, said) = rewind(archive, charter, (at, to), &[]);
    assert!(done, "{said}");
    said
}

//= docs/backup.md#restore-a-bft-space
//# A restore starts a new space.
//= docs/backup.md#restore-a-bft-space
//# It is checked against the old charter, so nobody has to trust another
//# member.
#[test]
fn a_bft_space_starts_again_as_a_new_one_as_of_a_moment() {
    let (old, new, states) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let client_key = key_of(states.path());
    // A client of the space `name` that `charter` makes, on the node at
    // `listen` with the keys in `dir`.
    let ask = |(listen, charter): &(String, String), dir: &Path, name: &str, args: &[&str]| {
        let peer = format!("1={listen},{}", key_of(dir));
        let joins = [
            "--dir",
            states.path().to_str().unwrap(),
            "--peer",
            &peer,
            "--charter",
            charter,
            "--space",
            name,
        ];
        let (done, shown) = client(&[&joins[..], args].concat());
        assert!(done, "{shown}");
        shown.lines().next().unwrap_or_default().to_owned()
    };
    let start = |(listen, charter): &(String, String), dir: &Path, more: &[&str]| {
        let run = [
            "--id",
            "1",
            "--listen",
            listen,
            "--client",
            &client_key,
            "--bft",
            charter,
            "--found",
        ];
        let mut console = Console::start(&[&run[..], more].concat(), dir);
        console.after("record");
        console
    };

    let ledger = chartered(
        old.path(),
        &states.path().join("ledger"),
        "shard 40\nspace 7 ledger\n",
    );
    let mut first = start(&ledger, old.path(), &["--archive", archive]);
    let on = |args: &[&str]| ask(&ledger, old.path(), "ledger", args);
    drop(on(&["put", "apple", "red"]));
    drop(on(&["put", "melon", "green"]));
    let before = past(&mut first, &[archive], "");
    let then = past(&mut first, &[archive], &before);
    drop(on(&["put", "apple", "brown"]));
    drop(on(&["del", "melon"]));
    let _until = past(&mut first, &[archive], &then);
    assert!(first.quit().is_empty(), "nothing more");

    let late = Command::new(OLEAPH)
        .args(["rewind", archive, "--charter", &ledger.1])
        .args(["--at", "2100-01-01T00:00:00Z"])
        .args(["--to", states.path().to_str().unwrap()])
        .output()
        .unwrap();
    let late = String::from_utf8(late.stderr).unwrap();
    assert!(late.contains("shows nothing past"), "not yet: {late}");
    let taken = (then.as_str(), states.path());
    let (done, whole) = rewind(&[archive], &ledger.1, taken, &["--shard", "40"]);
    assert!(!done && whole.contains("leave out `--shard`"), "{whole}");
    let restored = rewound(&[archive], &ledger.1, &then, states.path());
    let lines = format!("shard 41\nspace 8 again\n{restored}");
    let again = chartered(new.path(), &states.path().join("again"), &lines);
    let second = start(&again, new.path(), &[]);
    let anew = |args: &[&str]| ask(&again, new.path(), "again", args);
    assert_eq!(anew(&["get", "apple"]), "apple = red", "then");
    assert_eq!(anew(&["get", "melon"]), "melon = green");
    drop(anew(&["put", "apple", "yellow"]));
    assert_eq!(anew(&["get", "apple"]), "apple = yellow", "it goes on");
    assert!(second.quit().is_empty(), "nothing more");
    let third = start(&again, new.path(), &[]);
    assert_eq!(anew(&["get", "apple"]), "apple = yellow", "kept");
    assert!(third.quit().is_empty(), "nothing more");
}

/// The members of a committee of four: each keeps its keys in a directory
/// of its own, and its charter there too.
struct Four {
    homes: [tempfile::TempDir; 4],
    listens: [String; 4],
    /// Hold where each is to listen until it starts: any other test may be
    /// given an address that no one holds.
    sockets: [Cell<Option<UdpSocket>>; 4],
}

impl Four {
    fn new() -> Self {
        let homes = std::array::from_fn(|_| tempfile::tempdir().unwrap());
        let sockets: [_; 4] = std::array::from_fn(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
        let listens = sockets.each_ref();
        let listens = listens.map(|socket| socket.local_addr().unwrap().to_string());
        Self {
            homes,
            listens,
            sockets: sockets.map(|socket| Cell::new(Some(socket))),
        }
    }

    /// The path of `name` in the directory of each.
    fn each(&self, name: &str) -> [String; 4] {
        let path = |home: &tempfile::TempDir| home.path().join(name).to_str().unwrap().to_owned();
        self.homes.each_ref().map(path)
    }

    fn seats(&self) -> impl Iterator<Item = (u64, &Path, &String)> {
        let seats = self.homes.iter().zip(&self.listens);
        (1..)
            .zip(seats)
            .map(|(id, (home, listen))| (id, home.path(), listen))
    }

    /// Starts them all by the charter that begins with `lines`, each told
    /// what `more` says for it, and trusting the client of `client_key`.
    fn start(&self, lines: &str, client_key: &str, more: [Vec<&str>; 4]) -> Vec<Console> {
        let members = self.seats().map(|(id, home, listen)| {
            member_line(
                home,
                shard_of(lines),
                listen,
                (id, &format!("operator-{id}")),
            )
        });
        let charter = format!("{lines}{}", members.collect::<String>());
        let paths = self.each("charter");
        let seats = self.seats().zip(&paths).zip(more).zip(&self.sockets);
        seats
            .map(|((((id, home, listen), path), told), socket)| {
                std::fs::write(path, &charter).unwrap();
                let id = id.to_string();
                let run = ["--id", &id, "--listen", listen, "--client", client_key];
                let run = [&run[..], &["--bft", path, "--found"], &told].concat();
                drop(socket.take());
                Console::start(&run, home)
            })
            .collect()
    }

    /// What a client with the keys in `keys` gets for `args` on the
    /// space `name`.
    fn ask(&self, keys: &Path, name: &str, args: &[&str]) -> String {
        let [charter, ..] = self.each("charter");
        let peers = self
            .seats()
            .map(|(id, home, listen)| format!("{id}={listen},{}", key_of(home)));
        let peers: Vec<_> = peers.collect();
        let peers = peers.iter().flat_map(|peer| ["--peer", peer.as_str()]);
        let joins = ["--dir", keys.to_str().unwrap(), "--charter", &charter];
        let joins = joins.into_iter().chain(peers);
        let args = ["--space", name].into_iter().chain(args.iter().copied());
        let (done, shown) = client(&joins.chain(args).collect::<Vec<_>>());
        assert!(done, "{shown}");
        shown.lines().next().unwrap_or_default().to_owned()
    }
}

//= docs/bft.md#other-lines
//# A node that would keep its [archive](backup.md) longer than this does not
//# start.
/// Each operator goes by the record of their own member alone, and they come
/// to the same state.
#[test]
fn a_node_archives_a_bft_shard_no_longer_than_its_charter_lets_it() {
    let (home, archives) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let charter = home.path().join("charter");
    let member = alone(home.path(), 40, "127.0.0.1:7001");
    std::fs::write(&charter, format!("shard 40\narchive 3\n{member}")).unwrap();
    let archive = archives.path().join("all");
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    args.extend(["--bft", charter.to_str().unwrap()]);
    args.extend(["--archive", archive.to_str().unwrap()]);
    let weekly = [&args[..], &["--dir", home.path().to_str().unwrap()]].concat();
    let (is_started, said) = once("run", &weekly);
    assert!(!is_started, "a week is longer: {said}");
    assert!(said.contains("`--archive-days 3`"), "how to start: {said}");
    args.extend(["--archive-days", "3"]);
    let console = Console::start(&args, home.path());
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/backup.md#restore-a-bft-space
//# It should be the same for all.
#[test]
fn every_member_of_a_committee_goes_back_to_the_same_state() {
    let (old, new, keys) = (Four::new(), Four::new(), tempfile::tempdir().unwrap());
    let client_key = key_of(keys.path());
    let archives = old.each("archive");
    let recording = archives
        .each_ref()
        .map(|archive| vec!["--archive", archive.as_str()]);
    let lines = "shard 40\nspace 7 ledger\n";
    let mut first = old.start(lines, &client_key, recording);
    let on = |args: &[&str]| old.ask(keys.path(), "ledger", args);
    drop(on(&["put", "apple", "red"]));
    let before = past(&mut first[0], &[&archives[0]], "");
    let then = past(&mut first[0], &[&archives[0]], &before);
    drop(on(&["put", "apple", "brown"]));
    // At once: a round comes as often as it does, whoever waits for it.
    std::thread::scope(|all| {
        for (console, archive) in first.iter_mut().zip(&archives) {
            let _told = all.spawn(|| past(console, &[archive], &then));
        }
    });
    for console in first {
        assert!(console.quit().is_empty(), "nothing more");
    }

    let charters = old.each("charter");
    let own = archives.iter().zip(&charters).zip(&new.homes);
    let restored =
        own.map(|((archive, charter), home)| rewound(&[archive], charter, &then, home.path()));
    let restored: Vec<_> = restored.collect();
    // Each names the folder of its own operator before the state's hash.
    let is_same = |one: &String| one.lines().last() == restored[0].lines().last();
    assert!(restored.iter().all(is_same), "{restored:?}");
    let again = format!("shard 41\nspace 8 again\n{}", restored[0]);
    let second = new.start(&again, &client_key, [const { Vec::new() }; 4]);
    let anew = |args: &[&str]| new.ask(keys.path(), "again", args);
    assert_eq!(anew(&["get", "apple"]), "apple = red", "then");
    drop(anew(&["put", "apple", "yellow"]));
    assert_eq!(anew(&["get", "apple"]), "apple = yellow", "it goes on");
    for console in second {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

/// Each of the shards that splits made is recorded too, and believed on what
/// the one it split from says of its committee.
#[test]
fn a_bft_space_whose_keys_lie_in_two_shards_starts_again_as_one() {
    let (dir, new, states) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let keeps = (dir.path(), states.path());
    let more = ["--archive", archive];
    let (mut console, _, [registry, file]) = registered_committee_with(keeps, &more);
    let charter = dir.path().join("ledger");
    let charter = charter.to_str().unwrap();
    let ours = |args: &[&str]| on_ledger(("client", states.path(), registry.as_str()), args);
    for (key, value) in [("apple", "red"), ("melon", "green")] {
        let put = ours(&["put", key, value]);
        assert!(put.1.starts_with("committed at"), "{put:?}");
    }
    let whole = past(&mut console, &[archive], "");
    let whole = past(&mut console, &[archive], &whole);
    split_ledger(&mut console, dir.path(), (&file, "melon"));
    let put = ours(&["put", "melon", "ripe"]);
    assert!(put.1.starts_with("committed at"), "{put:?}");
    let first = shard_past(&mut console, &[archive], ("s91", ""));
    let then = shard_past(&mut console, &[archive], ("s91", &first));
    drop(past(&mut console, &[archive], &then));
    for args in [&["put", "apple", "brown"][..], &["del", "melon"]] {
        let changed = ours(args);
        assert!(changed.1.starts_with("committed at"), "{changed:?}");
    }
    let _until = shard_past(&mut console, &[archive], ("s91", &then));
    assert!(console.quit().is_empty(), "nothing more");

    let client_key = key_of(states.path());
    for (shard, at, melon) in [(41, &whole, "green"), (42, &then, "ripe")] {
        let restored = rewound(&[archive], charter, at, states.path());
        let lines = format!("shard {shard}\nspace 8 again\n{restored}");
        let path = states.path().join(format!("again-{shard}"));
        let home = new.path().join(shard.to_string());
        let (listen, again) = chartered(&home, &path, &lines);
        let run = ["--id", "1", "--listen", &listen, "--client", &client_key];
        let run = [&run[..], &["--bft", &again, "--found"]].concat();
        let mut second = Console::start(&run, &home);
        second.after("record");
        let peer = format!("1={listen},{}", key_of(&home));
        let held = |key: &str| {
            let known = ["--dir", states.path().to_str().unwrap()];
            let joins = ["--peer", &peer, "--charter", &again, "--space", "again"];
            let (done, shown) = client(&[&known[..], &joins, &["get", key]].concat());
            assert!(done, "{shown}");
            shown.lines().next().unwrap_or_default().to_owned()
        };
        assert_eq!(held("apple"), "apple = red", "s{shard}");
        assert_eq!(held("melon"), format!("melon = {melon}"), "s{shard}");
        assert!(second.quit().is_empty(), "nothing more");
    }

    // Without the record of the other shard some keys are nowhere.
    let lines = std::fs::read_dir(Path::new(archive).join("bft")).unwrap();
    let lines = lines.map(|line| line.unwrap().path());
    let named = format!("{:016x}-", 91);
    let of_other = |line: &std::path::PathBuf| {
        let name = line.file_name().unwrap().to_str().unwrap();
        name.starts_with(&named)
    };
    std::fs::remove_dir_all(lines.into_iter().find(of_other).unwrap()).unwrap();
    let lacking = Command::new(OLEAPH)
        .args(["rewind", archive, "--charter", charter, "--at", &then])
        .args(["--to", states.path().to_str().unwrap()])
        .output()
        .unwrap();
    let lacking = String::from_utf8(lacking.stderr).unwrap();
    assert!(lacking.contains("no shard holds the keys"), "{lacking}");
}

/// Whether a file under `dir` holds `text`, or has it in its name.
pub(super) fn tells(dir: &Path, text: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.to_str().unwrap().contains(text) {
            return true;
        }
        if path.is_dir() {
            return tells(&path, text);
        }
        let bytes = std::fs::read(path).unwrap();
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    })
}

//= docs/backup.md#seal-the-archive
//# **Without the key file the archive cannot be restored, ever.**
//= docs/backup.md#a-recovery-key
//# If the key file is lost, get it back from the archive.
#[test]
fn a_sealed_archive_restores_with_its_key_alone_even_once_lost() {
    let (old, new, archives) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let archive = archives.path().join("all");
    let (seal, other) = (archives.path().join("seal"), archives.path().join("other"));
    let oleaph = |args: &[&str]| {
        let ran = Command::new(OLEAPH).args(args).output().unwrap();
        let told = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(told).unwrap())
    };
    let does = |args: &[&str], word: &str| {
        let (is_done, told) = oleaph(args);
        assert!(is_done && told.contains(word), "{told}");
    };
    for path in [&seal, &other] {
        does(&["seal", path.to_str().unwrap()], "keep a copy");
    }
    let safe = archives.path().join("safe");
    let made = ["recovery", safe.to_str().unwrap(), "--split", "2/3"];
    does(
        &[&made[..], &["--archive-seal", seal.to_str().unwrap()]].concat(),
        "safe.3",
    );
    let place = archive.to_str().unwrap();
    let opened_by = ["--archive-seal", seal.to_str().unwrap()];
    let found = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let sending = [&found[..], &["--archive", place], &opened_by].concat();
    let mut first = Console::start(&sending, old.path());
    drop(ask_for(&mut first, "put apple crimson", 1, "ok at"));
    let mut shown = String::new();
    assert!(
        first.rounds_until("archive", |_| {
            shown = archived(&[&[place], &opened_by[..]].concat());
            shown.contains(" to ")
        }),
        "a span of time: {shown}"
    );
    let then = archived_until(&shown);
    assert!(first.quit().is_empty(), "nothing more");
    assert!(!tells(&archive, "crimson") && !tells(&archive, "apple"));

    let wrong = ["archive", place, "--archive-seal", other.to_str().unwrap()];
    for (args, why) in [
        (&["archive", place][..], "not an Oleaph DB file"),
        (&wrong, "another key"),
    ] {
        let (is_shown, told) = oleaph(args);
        assert!(!is_shown && told.contains(why), "{told}");
    }
    does(
        &[&["reseal", place], &opened_by[..]].concat(),
        "the other keys can go",
    );

    std::fs::remove_file(&seal).unwrap();
    let shares = [1, 3].map(|number| format!("{}.{number}", safe.display()));
    let with = ["--recovery", &shares[0], "--recovery", &shares[1]];
    does(
        &[&["recover", place], &with[..], &["--to", opened_by[1]]].concat(),
        "1 of 1 copies",
    );

    let own = ["--id", "1", "--listen", "127.0.0.1:0", "--restore", place];
    let rewinding = [&own[..], &["--at", then], &opened_by].concat();
    let mut second = Console::start(&rewinding, new.path());
    let got = ask_for(&mut second, "get apple", 1, "crimson");
    assert_eq!(got, "crimson", "then");
    assert!(second.quit().is_empty(), "nothing lost, nothing more");
}
