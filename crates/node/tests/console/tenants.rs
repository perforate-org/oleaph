//! Spaces that share a shard, opened and erased from the console.

use std::io::{BufRead as _, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::Duration;

use super::apps::{
    GUEST, Running, WEB_GUEST, edition_of, files, heard, http, http_signed, sent_to, unchanged,
    waits_of, websocket,
};
use super::apps::four::Four;
use super::archive::{chartered, rewind, shard_past, tells};
use super::{
    ANSWER_TIMEOUT, Console, OLEAPH, alone, apart, awaited, client, key_of, once, own_addr,
    principal_of, redis, renewal, talk,
};

/// The arguments `args` of a client with the keys in `who`, which is given
/// `charters`.
fn joins(who: &Path, charters: &[String], args: &[&str]) -> Vec<String> {
    let dir = who.to_str().unwrap();
    let given = charters.iter().flat_map(|charter| ["--charter", charter]);
    let joins = ["--dir", dir].into_iter().chain(given);
    joins
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect()
}

/// What `oleaph space` tells whoever has the keys in `who` of `args`.
pub(super) fn lodge(who: &Path, charters: &[String], args: &[&str]) -> (bool, String) {
    let args = joins(who, charters, args);
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    once("space", &args)
}

/// What whoever has the keys in `who` is shown of `ops` on the space
/// `name`.
fn ask(who: &Path, charters: &[String], (name, ops): (&str, &[&str])) -> (bool, String) {
    let args = joins(who, charters, &[&["--space", name], ops].concat());
    client(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Has s`shard`, whose terms were amended `serial` times, believe the
/// committee of its peer, whose lines are `peer`.
fn believe(console: &mut Console, dir: &Path, (shard, serial): (u64, u64), peer: &str) {
    let file = dir.join("amendment");
    let file = file.to_str().unwrap();
    let amendment = format!("shard {shard}\nserial {serial}\n{peer}\n");
    std::fs::write(file, &amendment).unwrap();
    let endorsement = console.ask(&format!("consent {file}"), 1);
    std::fs::write(file, format!("{amendment}{endorsement}\n")).unwrap();
    assert_eq!(
        console.ask(&format!("amend {file}"), 1),
        format!("ok: s{shard} is on terms {}", serial.saturating_add(1)),
        "believes its peer"
    );
}

/// The same, of a shard whose members `members` run, as three of them consent.
fn believe_together(
    members: &mut [Console],
    dir: &Path,
    (shard, serial): (u64, u64),
    peer: &str,
) {
    let file = dir.join("amendment");
    let file = file.to_str().unwrap();
    let mut amendment = format!("shard {shard}\nserial {serial}\n{peer}\n");
    std::fs::write(file, &amendment).unwrap();
    for console in members.iter_mut().take(3) {
        amendment.push_str(&console.ask(&format!("consent {file}"), 1));
        amendment.push('\n');
    }
    std::fs::write(file, amendment).unwrap();
    assert_eq!(
        members[0].ask(&format!("amend {file}"), 1),
        format!("ok: s{shard} is on terms {}", serial.saturating_add(1)),
        "believe their peer"
    );
}

/// A moment past the second of `before` that the record of s91 in `archive`
/// reaches: a space comes back as it was when the second of the moment began.
fn next_second(console: &mut Console, archive: &str, before: &str) -> String {
    let second = |moment: &str| moment.split('.').next().unwrap().to_owned();
    let mut then = before.to_owned();
    while second(&then) == second(before) {
        then = shard_past(console, &[archive], ("s91", &then));
    }
    then
}

/// A node with the keys in `dir`, which lets the clients of the transport
/// keys `clients` in, or takes everyone as a guest when there are none. It
/// keeps a directory of spaces, shard 90, of which its own caller and
/// `agent`, if any, are stewards, and shards 91 and 92, which they share, each
/// believing the directory's committee: each may use 100 units of one in a
/// second, and none is spare. The charters of the three come with it.
fn landlord(dir: &Path, clients: &[String], agent: Option<&str>) -> (Console, [String; 3]) {
    letting(dir, clients, (agent, "100 0"))
}

/// The same, where each space may use, and all of them past that, what
/// `quota` says, with the lines after it: `OWN` is the node's caller.
fn letting(
    dir: &Path,
    clients: &[String],
    (agent, quota): (Option<&str>, &str),
) -> (Console, [String; 3]) {
    let stewards = std::iter::once("OWN").chain(agent);
    let stewards: Vec<_> = stewards.map(|who| format!("steward {who}")).collect();
    chartering(dir, clients, (&stewards.join("\n"), quota))
}

/// The same, where the directory's charter has the lines `rules`.
fn chartering(dir: &Path, clients: &[String], lines: (&str, &str)) -> (Console, [String; 3]) {
    let (console, charters, _args) = hosting(dir, clients, lines, &[]);
    (console, charters)
}

/// The same, started with `more` arguments: all it was started with comes
/// with it.
pub(super) fn hosting(
    dir: &Path,
    clients: &[String],
    (rules, quota): (&str, &str),
    more: &[&str],
) -> (Console, [String; 3], Vec<String>) {
    let listen = own_addr();
    let charter = |name: &str, shard: u64, lines: &str| {
        let file = dir.join(name);
        let member = alone(dir, shard, &listen);
        std::fs::write(&file, format!("shard {shard}\n{lines}\n{member}")).unwrap();
        file.to_str().unwrap().to_owned()
    };
    let own = principal_of(dir);
    let directory = charter("directory", 90, &rules.replace("OWN", &own));
    let shared = format!("shared 90 {}", quota.replace("OWN", &own));
    let [east, west] =
        [("east", 91), ("west", 92)].map(|(name, shard)| charter(name, shard, &shared));
    let mut args = vec!["--id", "1", "--listen", &listen];
    args.extend(["--bft", &directory, "--bft", &east, "--bft", &west]);
    args.extend(clients.iter().flat_map(|key| ["--client", key]));
    if clients.is_empty() {
        args.extend(["--guests", "100"]);
    }
    args.extend(more);
    let mut console = Console::start(&args, dir);
    if more.contains(&"--http") {
        let calling = console.read(1);
        assert!(calling.starts_with("calling apps over HTTP"), "{calling}");
    }
    // The directory's lines come first: its peer line, and its one voter's.
    let vouchers = console.ask("vouchers", 6);
    let peer: Vec<_> = vouchers.lines().take(2).collect();
    for shard in [91, 92] {
        believe(&mut console, dir, (shard, 0), &peer.join("\n"));
    }
    let args = args.into_iter().map(str::to_owned).collect();
    (console, [directory, east, west], args)
}

//= docs/shared-shards.md#use-a-space
//# Only that key reads, writes and erases it.
#[test]
fn whoever_opens_a_space_reads_and_writes_it_alone() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &bob].map(|dir| key_of(dir.path()));
    let (mut console, charters) = landlord(node.path(), &keys, None);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");

    let lodge = |who: &tempfile::TempDir, verb, name| lodge(who.path(), &charters, &[verb, name]);
    let ask =
        |who: &tempfile::TempDir, name: &str, ops: &[&str]| ask(who.path(), &charters, (name, ops));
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
    let stolen = "refused: the shard does not let the sender do this";
    starts((&bob, "shop", &["put", "a", "stolen"]), stolen);
    // Nor may she write more than her share, and all that is spare.
    let long = "x".repeat(110 << 10);
    let much = "refused: the space used its share of the shard for this second";
    starts((&ann, "shop", &["put", "a", &long]), much);
    assert_eq!(lodge(&bob, "erase", "shop"), taken);
    starts((&ann, "shop", &both), "a = apple\nb = box\n");

    let erased = (true, "ok: shop is erased".to_owned());
    assert_eq!(lodge(&ann, "erase", "shop"), erased);
    let (found, why) = ask(&ann, "shop", &both);
    assert!(!found, "gone: {why}");
    starts((&bob, "game", &both), "a = axe\nb = (none)\n");
}

//= docs/shared-shards.md#charge-for-it
//# only that principal opens spaces
//= docs/shared-shards.md#charge-for-it
//# It can neither write nor erase it afterwards.
#[test]
fn where_openers_are_named_only_they_open_spaces() {
    let [node, ann, cashier] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &cashier].map(|dir| key_of(dir.path()));
    let [hers, theirs] = [&ann, &cashier].map(|dir| principal_of(dir.path()));
    let rules = format!("steward OWN\nopener {theirs}\nnames tagged");
    let paid = format!("100 0\nprepaid {theirs} 1 0 1");
    let (mut console, charters) = chartering(node.path(), &keys, (&rules, &paid));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");

    let lodge = |who: &tempfile::TempDir, args: &[&str]| lodge(who.path(), &charters, args);
    let refused = (false, "oleaph: the directory refused".to_owned());
    assert_eq!(lodge(&ann, &["open", "shop"]), refused);
    assert_eq!(lodge(&ann, &["open-for", "shop", &hers]), refused);
    let own = console.ask("tenant 90 open shop", 1);
    assert!(own.contains("may not open spaces here"), "{own}");

    let opened = (true, format!("ok: shop-r6f6zyk is open for {hers}"));
    assert_eq!(lodge(&cashier, &["open-for", "shop", &hers]), opened);
    let told = (
        true,
        "ok: 500 credits were paid for shop-r6f6zyk in all".to_owned(),
    );
    assert_eq!(lodge(&cashier, &["pay", "shop-r6f6zyk", "500"]), told);
    let put = |who: &tempfile::TempDir| {
        let (_, shown) = ask(
            who.path(),
            &charters,
            ("shop-r6f6zyk", &["put", "a", "apple"]),
        );
        shown
    };
    let wrote = put(&ann);
    assert!(wrote.starts_with("committed at"), "{wrote}");
    let stolen = put(&cashier);
    assert!(stolen.starts_with("refused: "), "{stolen}");
}

//= docs/shared-shards.md#set-it-up
//# Such a guest can read the directory, and open, read and write a space of
//# its own, and nothing else.
#[test]
fn a_guest_reads_and_writes_what_is_its_own_alone() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let (mut console, charters) = landlord(node.path(), &[], None);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let lodge = |who: &tempfile::TempDir, verb, name| lodge(who.path(), &charters, &[verb, name]);
    let ask =
        |who: &tempfile::TempDir, name: &str, ops: &[&str]| ask(who.path(), &charters, (name, ops));
    for (who, name) in [(&ann, "shop"), (&bob, "game")] {
        let opened = (true, format!("ok: {name} is open"));
        assert_eq!(lodge(who, "open", name), opened);
        let held = format!("a = {name}\na = {name}\n");
        let asked: [(&[&str], &str); 2] = [
            (&["put", "a", name], "committed at"),
            (&["get", "a", "get", "a"], &held),
        ];
        for (ops, with) in asked {
            let (_, shown) = ask(who, name, ops);
            assert!(shown.starts_with(with), "{ops:?}: {shown}");
        }
        assert!(lodge(who, "balance", name).0, "{name} is its own");
    }
    let unallowed = "refused: the shard does not let the sender do this";
    let (done, read) = ask(&bob, "shop", &["get", "a"]);
    let failed = read.strip_prefix("oleaph: ").unwrap();
    assert!(!done && failed.starts_with(unallowed), "{read}");
    let (_, written) = ask(&bob, "shop", &["put", "a", "b"]);
    assert!(written.starts_with(unallowed), "{written}");
    let (_, left) = ask(&ann, "shop", &["get", "a"]);
    assert!(left.starts_with("a = shop"), "as it was: {left}");
    let taken = (false, "oleaph: the name is taken".to_owned());
    assert_eq!(lodge(&bob, "balance", "shop"), taken);
    // What the node's operator does not share is nobody's.
    let (_, shown) = ask(&bob, "default", &["get", "a"]);
    assert!(!shown.contains("a = "), "{shown}");
}

//= docs/shared-shards.md#charge-for-it
//# A space that never paid cannot be written.
//= docs/shared-shards.md#charge-for-it
//# Each space counts as 2 KiB even when empty.
#[test]
fn a_space_that_is_not_paid_for_is_read_and_not_written() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    // Twenty credits a command, and one for each GiB held for a second: five
    // hold a space of a few bytes, which counts as 2 KiB, for 30 days.
    // Holding it costs a whole one whenever it is billed in a later second,
    // so what is paid leaves some for a machine that takes its time.
    let quota = "100 0\nprepaid OWN 20 1 30";
    let (mut console, charters) = letting(node.path(), &[key_of(ann.path())], (None, quota));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let lodge = |who: &Path, args: &[&str]| lodge(who, &charters, args);
    assert!(lodge(ann.path(), &["open", "shop"]).0, "opened");
    let ask = |ops: &[&str]| ask(ann.path(), &charters, ("shop", ops)).1;
    let unpaid = "refused: too little is left of what was paid for the space";
    let refused = ask(&["put", "a", "apple"]);
    assert!(refused.starts_with(unpaid), "{refused}");
    let broke = "0 credits left of 0 paid, 5 of them kept to hold it and its 0 bytes: \
                 takes no writes until more is paid";
    assert_eq!(
        lodge(ann.path(), &["balance", "shop"]),
        (true, broke.to_owned())
    );

    let hers = lodge(ann.path(), &["pay", "shop", "41"]);
    assert_eq!(
        hers,
        (
            false,
            "oleaph: the shard's spaces do not pay this client".to_owned()
        )
    );
    let paid = lodge(node.path(), &["pay", "shop", "40"]);
    assert_eq!(
        paid,
        (true, "ok: 40 credits were paid for shop in all".to_owned())
    );
    let written = ask(&["put", "a", "apple"]);
    assert!(written.starts_with("committed at"), "{written}");
    let again = ask(&["put", "a", "pear"]);
    assert!(again.starts_with(unpaid), "{again}");
    assert_eq!(ask(&["get", "a"]).lines().next(), Some("a = apple"));
    // What another shard's charter says is not what this one costs.
    let west = std::fs::read_to_string(&charters[2]).unwrap();
    let free = west.lines().filter(|line| !line.starts_with("prepaid"));
    let free: Vec<_> = free.collect();
    std::fs::write(&charters[2], free.join("\n")).unwrap();
    let (told, balance) = lodge(ann.path(), &["balance", "shop"]);
    assert!(told && balance.contains("left of 40 paid"), "{balance}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#charge-for-it
//# that many days after the balance reached zero, the nodes delete it
/// A credit lasts a byte for a second, the space itself is 2,048 of them,
/// and nobody is given time to pay.
#[test]
fn a_node_erases_a_space_that_nobody_pays_for_by_itself() {
    let node = tempfile::tempdir().unwrap();
    let quota = "100 0\nprepaid OWN 1 1073741824 0 0";
    let (mut console, charters) = letting(node.path(), &[], (None, quota));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let lodge = |args: &[&str]| lodge(node.path(), &charters, args);
    assert!(lodge(&["open", "shop"]).0, "opened");
    assert!(lodge(&["pay", "shop", "20000"]).0, "paid");
    let put = ask(node.path(), &charters, ("shop", &["put", "a", "apple"])).1;
    assert!(put.starts_with("committed at"), "{put}");
    let left = awaited(
        &mut console,
        "endorse follow errand",
        ("tenants 90", 1),
        |shown| shown == "no space",
    );
    assert_eq!(left, "no space", "erased");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#use-a-space
//# It counts as stored until the members delete it, and that deletion is free.
/// Nobody reads it again: its member finds it.
#[test]
fn a_value_that_expired_costs_its_space_nothing_more() {
    let node = tempfile::tempdir().unwrap();
    let quota = "100 1000\nprepaid OWN 1 1073741824 30";
    let (mut console, charters) = letting(node.path(), &[], (None, quota));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let lodge = |args: &[&str]| lodge(node.path(), &charters, args);
    assert!(lodge(&["open", "shop"]).0, "opened");
    assert!(lodge(&["pay", "shop", "1000000000000"]).0, "paid");
    let args = joins(node.path(), &charters, &[]);
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (mut gateway, addr) = redis(&args, "shop");
    talk(&addr, "SET lasts v\r\n", "+OK\r\n");
    redis::hears_at_once(&addr);
    let held = || {
        let (told, balance) = lodge(&["balance", "shop"]);
        assert!(told, "{balance}");
        let bytes = balance.split("to hold it and its ").nth(1);
        bytes
            .and_then(|bytes| bytes.split(' ').next())
            .unwrap_or_default()
            .to_owned()
    };
    let lasting = held();
    talk(&addr, "SET ends v\r\n", "+OK\r\n");
    assert_ne!(held(), lasting, "it counts");
    talk(&addr, "PEXPIRE ends 1\r\n", ":1\r\n");
    let gone = console.rounds_until("reap", |_| held() == lasting);
    assert!(gone, "{}, not {lasting}", held());
    gateway.kill().unwrap();
    let _status = gateway.wait().unwrap();
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn the_nodes_carry_what_opens_and_erases_a_space() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let steward = principal_of(dir);
    let (mut console, _charters) = landlord(dir, &[], None);

    assert_eq!(
        console.ask("tenant 90 open shop", 1),
        "error: no shard takes spaces",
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
    let left = awaited(
        &mut console,
        "endorse follow errand",
        ("tenants 90", 1),
        |shown| shown == "no space",
    );
    assert_eq!(left, "no space", "erased");
    assert_eq!(console.ask("tenant 90 open shop", 1), "ok", "opens");
    assert_eq!(
        console.ask("tenants 90", 1),
        format!("t2 shop s91 open {steward}"),
        "the name is free again"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn nodes_that_share_no_shard_carry_errands_between_theirs() {
    let [one, two] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let steward = format!("steward {}", principal_of(one.path()));
    let [mut directory, mut shard] =
        apart((one.path(), 90, &steward), (two.path(), 91, "shared 90"));
    let ours = directory.ask("vouchers", 2);
    believe(&mut shard, two.path(), (91, 0), &ours);
    assert_eq!(directory.ask("tenant 90 share 91", 1), "ok", "shared");
    assert_eq!(directory.ask("tenant 90 open shop", 1), "ok", "opens");
    assert_eq!(directory.ask("tenant 90 erase 1", 1), "ok", "erases");
    let mut left = String::new();
    let is_erased = directory.rounds_until("follow errand", |directory| {
        for chore in ["follow", "errand"] {
            shard.after(chore);
        }
        left = directory.ask("tenants 90", 1);
        left == "no space"
    });
    assert!(is_erased, "{left}");
    for console in [directory, shard] {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

/// What the owner with the keys in `who` is told who installs `file` as `app` in
/// the space `name`.
fn installs(who: &Path, charters: &[String], (name, app, file): (&str, &str, &str)) {
    let args = joins(who, charters, &["--space", name, "install", app, file]);
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (done, told) = once("apps", &args);
    let installed = format!("ok: {name}'s shards installed it: version ");
    assert!(done && told.starts_with(&installed), "{told}");
}

//= docs/shared-shards.md#run-apps
//# [Migrations](apps.md#change-the-data-an-app-keeps) work as in other `bft` spaces.
#[test]
fn an_app_of_a_space_that_shares_a_shard_changes_its_data_and_goes_back() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = free.local_addr().unwrap().to_string();
    drop(free);
    let more = ["--http", addr.as_str()];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    let old = unchanged(node.path());
    installs(ann.path(), &charters, ("shop", "till", &old));
    let key = waits_of("ann");
    let post = |target: &str, body: &str| http(&addr, "POST", target, body);
    let put = post(&format!("/shop/till/set-get?key={key}"), "3");
    assert!(put.ends_with("\r\n\r\n3"), "{put}");

    // The next keeps milliseconds in place of seconds.
    installs(ann.path(), &charters, ("shop", "till", GUEST));
    let apps = |words: &[&str]| {
        let args = [&["--space", "shop"], words].concat();
        let args = joins(ann.path(), &charters, &args);
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        once("apps", &args)
    };
    let mut told = String::new();
    let is_done = console.rounds_within("errand", BRINGS, |_| {
        told = apps(&["migrations", "till"]).1;
        told.contains("s91 done")
    });
    assert!(is_done, "{told}");
    let twice = post("/shop/till/wait-twice?arg=ann", "");
    assert!(twice.ends_with("\r\n\r\n3000 6000"), "{twice}");

    let first = edition_of(&old).to_string();
    let (done, said) = apps(&["switch", "till", &first]);
    assert!(done, "{said}");
    let sum = post(&format!("/shop/till/add?key={key}&arg=0&arg="), "");
    assert!(sum.ends_with("\r\n\r\n6"), "{sum}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# The owner reads [what an app printed](apps.md#read-its-logs) with `oleaph logs`, as in other `bft`
//# spaces, and nobody else does but the operator of a node, at its console.
//= docs/shared-shards.md#run-apps
//# sends the logs of such a space on too.
#[test]
fn the_owner_alone_reads_what_an_app_of_a_space_that_shares_a_shard_logged() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = free.local_addr().unwrap().to_string();
    drop(free);
    let more = ["--http", addr.as_str()];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    for (who, name) in [(&ann, "shop"), (&bob, "bank")] {
        assert!(lodge(who.path(), &charters, &["open", name]).0, "opened");
        installs(who.path(), &charters, (name, "till", GUEST));
        let target = format!("/{name}/till/say?arg={name}-visitor");
        let said = http(&addr, "POST", &target, "");
        assert!(said.starts_with("HTTP/1.1 200 "), "{said}");
    }
    let looks = |who: &Path, name: &str| {
        let args = joins(who, &charters, &["--space", name]);
        let args = args.iter().map(String::as_str);
        once(
            "logs",
            &std::iter::once("till").chain(args).collect::<Vec<_>>(),
        )
    };
    let (looked, shown) = looks(ann.path(), "shop");
    assert!(looked && shown.contains("shop-visitor"), "{shown}");
    assert!(shown.contains(" shard 91 "), "{shown}");
    assert!(!shown.contains("bank-visitor"), "another's: {shown}");
    for name in ["bank", "none"] {
        let (heard, barred) = looks(ann.path(), name);
        assert!(!heard, "{barred}");
        assert!(!barred.contains("bank-visitor"), "{barred}");
    }
    let places = ann.path().join("places");
    std::fs::write(
        &places,
        format!("kept {}\n", ann.path().join("kept").display()),
    )
    .unwrap();
    let sends = |name: &str| {
        let args = joins(ann.path(), &charters, &["--space", name, "--once"]);
        let args = args.iter().map(String::as_str);
        let args = std::iter::once(places.to_str().unwrap()).chain(args);
        once("forward", &args.collect::<Vec<_>>())
    };
    let (sent, some) = sends("shop");
    assert!(sent && !some.contains("sent 0 calls"), "{some}");
    let (sent_again, nothing) = sends("shop");
    assert!(sent_again && nothing.contains("sent 0 calls"), "{nothing}");
    let (sent_others, why) = sends("bank");
    assert!(!sent_others, "{why}");
    let told = console.ask("logs bank till", 6);
    assert!(told.contains("bank-visitor"), "{told}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# When the space moves, what
//# its apps printed before stays on the nodes of the shard it was on, for 7 days, and `oleaph logs`
//# shows that too.
#[test]
fn the_owner_reads_what_an_app_logged_before_its_space_moved() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let addr = free_door();
    let more = ["--http", addr.as_str()];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    installs(ann.path(), &charters, ("shop", "till", GUEST));
    let say = |word: &str| http(&addr, "POST", &format!("/shop/till/say?arg={word}"), "");
    let early = say("early-visitor");
    assert!(early.starts_with("HTTP/1.1 200 "), "{early}");
    let kept = node.path().join("logs/apps");
    let is_noted = || {
        let places = std::fs::read_dir(&kept).into_iter().flatten().flatten();
        let mut places = places.map(|place| place.path().join("@whose"));
        places.any(|whose| whose.exists())
    };
    assert!(console.rounds_within("errand", BRINGS, |_| is_noted()));

    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared");
    assert_eq!(console.ask("tenant 90 move 1 92", 1), "ok", "asked");
    let mut shown = String::new();
    let is_moved = console.rounds_within("errand", BRINGS, |asked| {
        shown = asked.ask("tenants 90", 1);
        shown.contains("shop s92 open")
    });
    assert!(is_moved, "{shown}");
    let late = say("late-visitor");
    assert!(late.starts_with("HTTP/1.1 200 "), "{late}");
    let looks = |who: &Path| {
        let args = joins(who, &charters, &["--space", "shop"]);
        let args = args.iter().map(String::as_str);
        let args: Vec<_> = std::iter::once("till").chain(args).collect();
        once("logs", &args)
    };
    let (has_looked, told) = looks(ann.path());
    let [before, after] = ["early-visitor", "late-visitor"].map(|word| told.find(word));
    assert!(has_looked && before.is_some() && before < after, "{told}");
    assert!(!looks(bob.path()).0, "another's");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# It
//# goes on when the space moves, and sends what was logged before that and not sent by then.
#[test]
fn what_an_app_logged_is_sent_on_when_its_space_moves() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let addr = free_door();
    let more = ["--http", addr.as_str()];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    installs(ann.path(), &charters, ("shop", "till", GUEST));
    let say = |word: &str| {
        let said = http(&addr, "POST", &format!("/shop/till/say?arg={word}"), "");
        assert!(said.starts_with("HTTP/1.1 200 "), "{said}");
    };
    say("early-visitor");

    // One goes on sending, and the other does so now and then.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let [seen, archive] = ["seen", "archive"].map(|name| ann.path().join(name));
    let collector = format!(
        "seen otlp+http://{}/v1/logs",
        listener.local_addr().unwrap()
    );
    std::fs::write(&seen, collector).unwrap();
    let kept = ann.path().join("kept");
    std::fs::write(&archive, format!("archive {}", kept.display())).unwrap();
    let args = joins(ann.path(), &charters, &["--space", "shop"]);
    let sends = Command::new(OLEAPH)
        .args(["forward", seen.to_str().unwrap()])
        .args(&args)
        .spawn();
    let sends = Running(sends.unwrap());
    let shows = Command::new(OLEAPH)
        .args(["logs", "till", "--follow"])
        .args(&args)
        .stdout(Stdio::piped())
        .spawn();
    let mut shows = Running(shows.unwrap());
    let printed = BufReader::new(shows.0.stdout.take().unwrap());
    let (says, said) = mpsc::channel();
    let _reading = thread::spawn(move || {
        let mut told = printed.lines().map_while(Result::ok);
        told.try_for_each(|line| says.send(line))
    });
    let is_shown = |word: &str| {
        std::iter::from_fn(|| said.recv_timeout(ANSWER_TIMEOUT).ok())
            .any(|line| line.contains(word))
    };
    assert!(is_shown("early-visitor"));
    let is_sent = |word: &str| (0..5).any(|_| sent_to(&listener, "200 OK").1.contains(word));
    assert!(is_sent("early-visitor"));
    let archives = || {
        let args = args.iter().map(String::as_str);
        let args = [archive.to_str().unwrap(), "--once"]
            .into_iter()
            .chain(args);
        let (is_done, told) = once("forward", &args.collect::<Vec<_>>());
        assert!(is_done, "{told}");
        files(&kept)
    };
    let sent = |word: &str| {
        let there = archives();
        let texts = there.iter().map(|(_, text)| text.matches(word).count());
        texts.sum::<usize>()
    };
    let once_there = sent("early-visitor");
    assert!(once_there > 0);

    say("later-visitor");
    let logs = node.path().join("logs/apps");
    let is_noted = || {
        let places = std::fs::read_dir(&logs).into_iter().flatten().flatten();
        let mut places = places.map(|place| place.path().join("@whose"));
        places.any(|whose| whose.exists())
    };
    assert!(console.rounds_within("errand", BRINGS, |_| is_noted()));
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared");
    assert_eq!(console.ask("tenant 90 move 1 92", 1), "ok", "asked");
    let is_moved = console.rounds_within("errand", BRINGS, |asked| {
        asked.ask("tenants 90", 1).contains("shop s92 open")
    });
    assert!(is_moved);
    say("last-visitor");
    assert!(is_sent("last-visitor"), "it found where the space went");
    assert!(is_shown("last-visitor"), "and so did this one");
    for word in ["early-visitor", "later-visitor", "last-visitor"] {
        assert_eq!(sent(word), once_there, "{word}");
    }
    drop((sends, shows));
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# An address inside a private network is refused even if you list it
#[test]
fn an_app_of_a_space_that_shares_a_shard_does_not_call_the_node_s_own_network() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = free.local_addr().unwrap().to_string();
    drop(free);
    let more = ["--http", addr.as_str()];
    let lines = ("steward OWN", "1000 1000");
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    installs(ann.path(), &charters, ("shop", "till", GUEST));
    let inside = TcpListener::bind("127.0.0.1:0").unwrap();
    inside.set_nonblocking(true).unwrap();
    let place = inside.local_addr().unwrap().to_string();
    let args = joins(
        ann.path(),
        &charters,
        &["--space", "shop", "outcalls", &place],
    );
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (done, told) = once("apps", &args);
    assert!(done && told.starts_with("ok"), "{told}");

    let post = |target: &str| http(&addr, "POST", target, "");
    let asked = post(&format!("/shop/till/fetch?key=k&arg=http://{place}/"));
    assert!(asked.ends_with("\r\n\r\nasked"), "{asked}");
    let mut taken = String::new();
    let is_told = console.rounds_within("send", BRINGS, |_| {
        taken = post("/shop/till/take?key=k");
        taken.ends_with("\r\n\r\nctx Forbidden")
    });
    assert!(is_told, "{taken}");
    let called = inside.accept().map_err(|error| error.kind());
    assert!(
        matches!(called, Err(std::io::ErrorKind::WouldBlock)),
        "nobody called"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has the till of the shop, at `addr`, set a timer that is long due, and waits
/// until it left what it says at `key`.
fn rings(console: &mut Console, addr: &str, key: &str) {
    let post = |target: &str| http(addr, "POST", target, "");
    let set = post(&format!("/shop/till/ring?key={key}&arg=1"));
    assert!(set.ends_with("\r\n\r\nset"), "{set}");
    let mut taken = String::new();
    let is_rung = console.rounds_within("errand", BRINGS, |_| {
        taken = post(&format!("/shop/till/take?key={key}"));
        taken.ends_with("\r\n\r\nctx rang")
    });
    assert!(is_rung, "{key}: {taken}");
}

//= docs/shared-shards.md#run-apps
//# Anyone may call the apps of a space over HTTP, at a node that has the
//# directory's charter, and need not sign.
//= docs/shared-shards.md#run-apps
//# When a space moves to another shard, its apps move with it, and so do their timers.
#[test]
fn an_app_of_a_space_that_shares_a_shard_answers_anyone_wherever_that_is() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let lines = ("steward OWN", "100 1000");
    let addr = own_addr();
    let more = ["--http", addr.as_str()];
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    for shard in [91, 92] {
        let shared = console.ask(&format!("tenant 90 share {shard}"), 1);
        assert_eq!(shared, "ok", "{shard}");
    }
    for (who, name) in [(&ann, "shop"), (&bob, "game")] {
        assert!(lodge(who.path(), &charters, &["open", name]).0, "{name}");
    }
    installs(ann.path(), &charters, ("shop", "till", GUEST));
    installs(ann.path(), &charters, ("shop", "web", WEB_GUEST));
    installs(bob.path(), &charters, ("game", "web", WEB_GUEST));

    let get = |target: &str| http(&addr, "GET", target, "");
    let says =
        |said: &str, last: &str| assert!(said.ends_with(&format!("\r\n\r\n{last}")), "{said}");
    says(&get("/shop/till/echo?arg=a&arg=b"), "ab");
    says(&get("/shop/till/caller"), "anonymous");
    for method in ["GET", "POST"] {
        let (said, signer) = http_signed(&addr, (method, "/shop/till/caller"), 1);
        let told = [b"principal ".as_slice(), signer.as_bytes()].concat();
        let shown = String::from_utf8_lossy(&said).into_owned();
        assert!(said.ends_with(&told), "{method}: {shown}");
    }
    for count in ["1", "2"] {
        says(&http(&addr, "POST", "/shop/web/count", ""), count);
    }
    says(&get("/shop/web/count"), "2");
    says(&get("/game/web/count"), "0");
    let missing = get("/game/till/echo?arg=a");
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
    rings(&mut console, &addr, "k");

    let home = console.ask("tenants 90", 2);
    let to = if home.contains("shop s91") { 92 } else { 91 };
    assert_eq!(console.ask(&format!("tenant 90 move 1 {to}"), 1), "ok");
    let mut shown = String::new();
    let is_moved = console.rounds_within("errand", BRINGS, |asked| {
        shown = asked.ask("tenants 90", 2);
        shown.contains(&format!("shop s{to} open"))
    });
    assert!(is_moved, "with its apps: {shown}");
    says(&get("/shop/web/count"), "2");
    says(&http(&addr, "POST", "/shop/web/count", ""), "3");
    says(&get("/shop/till/echo?arg=a"), "a");
    rings(&mut console, &addr, "z");
    assert!(console.quit().is_empty(), "nothing more");
}

/// A free place of this host to listen at over TCP.
pub(super) fn free_door() -> String {
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    free.local_addr().unwrap().to_string()
}

/// Has the site of the shop say `text` at `door` until `room` hears it, and
/// checks that it hears nothing of the others.
fn reaches(console: &mut Console, (door, text): (&str, &str), room: &mut TcpStream) {
    let briefly = Duration::from_millis(500);
    room.set_read_timeout(Some(briefly)).unwrap();
    let is_there = console.rounds_within("errand", BRINGS, |_| {
        let said = http(door, "POST", "/shop/site/say", text);
        assert!(said.ends_with("\r\n\r\nsaid"), "{said}");
        room.peek(&mut [0]).is_ok()
    });
    assert!(is_there, "{text}");
    while room.peek(&mut [0]).is_ok() {
        assert_eq!(heard(room), text, "of its own space alone");
    }
}

//= docs/shared-shards.md#run-apps
//# What an app publishes reaches the WebSockets of its own space that listen, at every node, and goes
//# on to after the space moved.
#[test]
fn what_an_app_of_a_space_that_shares_a_shard_publishes_reaches_its_space_alone() {
    let [node, gate_dir, ann, bob] = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let doors = [(); 2].map(|()| free_door());
    let [near, far] = doors.each_ref().map(String::as_str);
    let lines = ("steward OWN", "100 1000");
    let more = ["--http", near, "--found"];
    let (mut console, charters, args) = hosting(node.path(), &[], lines, &more);
    for shard in [91, 92] {
        let shared = console.ask(&format!("tenant 90 share {shard}"), 1);
        assert_eq!(shared, "ok", "{shard}");
    }
    for (who, name) in [(&ann, "shop"), (&bob, "game")] {
        assert!(lodge(who.path(), &charters, &["open", name]).0, "{name}");
        installs(who.path(), &charters, (name, "site", WEB_GUEST));
    }

    let listen = args.iter().skip_while(|arg| *arg != "--listen").nth(1);
    let peer = format!("1={},{}", listen.unwrap(), key_of(node.path()));
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let gate_listen = socket.local_addr().unwrap().to_string();
    drop(socket);
    let known = ["--id", "2", "--listen", &gate_listen, "--peer", &peer];
    let known = [&known[..], &["--charter", &charters[0], "--http", far]].concat();
    let mut gate = Console::start(&known, gate_dir.path());
    assert!(gate.read(1).starts_with("calling apps over HTTP"));
    let added = format!("add 2 {gate_listen} {}", key_of(gate_dir.path()));
    let mut told = String::new();
    let is_added = console.rounds_until("send", |console| {
        told = console.ask(&added, 1);
        told.starts_with("ok")
    });
    assert!(is_added, "{told}");

    // The gateway learns of the game first, and so knows neither space by the
    // number that the other node does.
    let mut strange = Vec::new();
    for name in ["game", "shop"] {
        let is_served = gate.rounds_until("send", |_| {
            http(far, "GET", &format!("/{name}/site/"), "").starts_with("HTTP/1.1 200 ")
        });
        assert!(is_served, "{name}");
    }
    for door in [near, far] {
        strange.push(websocket(door, "/game/site/room"));
    }
    let mut rooms = [near, far].map(|door| websocket(door, "/shop/site/room"));
    for room in &mut rooms {
        reaches(&mut console, (near, "here"), room);
    }

    let home = console.ask("tenants 90", 2);
    let to = if home.contains("shop s91") { 92 } else { 91 };
    let of_shop = home.lines().find(|line| line.contains(" shop ")).unwrap();
    let number = of_shop.split_whitespace().next().unwrap();
    let moves = format!("tenant 90 move {} {to}", number.trim_start_matches('t'));
    assert_eq!(console.ask(&moves, 1), "ok");
    let is_moved = console.rounds_within("errand", BRINGS, |console| {
        let shown = console.ask("tenants 90", 2);
        shown.contains(&format!("shop s{to} open"))
    });
    assert!(is_moved);
    for room in &mut rooms {
        // What it heard for the other's sake.
        room.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        while room.peek(&mut [0]).is_ok() {
            assert_eq!(heard(room), "here");
        }
    }
    for room in &mut rooms {
        reaches(&mut console, (far, "there"), room);
    }
    for room in &mut strange {
        room.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        assert!(room.peek(&mut [0]).is_err(), "another space's");
    }
    assert!(gate.quit().is_empty(), "nothing more");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#where-spaces-go
//# Data, owner and usage stay the same, and clients find the new place without
//# a change.
#[test]
fn a_steward_moves_a_space_and_its_owner_finds_it() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let (mut console, charters) = landlord(node.path(), &[key_of(ann.path())], None);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    let ask = |ops: &[&str]| ask(ann.path(), &charters, ("shop", ops)).1;
    let put = ask(&["put", "a", "apple"]);
    assert!(put.starts_with("committed at"), "{put}");

    let owner = principal_of(ann.path());
    // The next errands are ten seconds away, and so is when the shards next
    // follow the directory: 92 was not told of 91 yet.
    for chore in ["errand", "follow"] {
        drop(console.ask(&format!("after {chore}"), 1));
    }
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");
    assert_eq!(console.ask("tenant 90 move 1 92", 1), "ok", "asked");
    let mut shown = String::new();
    let is_moved = console.rounds_within("reap", BRINGS, |asked| {
        shown = asked.ask("tenants 90", 1);
        shown.contains("s92 open")
    });
    assert!(is_moved, "at once: {shown}");
    assert_eq!(shown, format!("t1 shop s92 open {owner}"), "moved");
    assert_eq!(ask(&["get", "a"]).lines().next(), Some("a = apple"));
    let changed = ask(&["put", "a", "pear"]);
    assert!(changed.starts_with("committed at"), "{changed}");
    assert_eq!(ask(&["get", "a"]).lines().next(), Some("a = pear"));
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_steward_who_moves_a_space_brings_it_there_at_once() {
    let [node, ann, agent] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &agent].map(|dir| key_of(dir.path()));
    let steward = principal_of(agent.path());
    let (mut console, charters) = landlord(node.path(), &keys, Some(&steward));
    for shard in [91, 92] {
        let shared = console.ask(&format!("tenant 90 share {shard}"), 1);
        assert_eq!(shared, "ok", "{shard}");
    }
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    let ask = |ops: &[&str]| ask(ann.path(), &charters, ("shop", ops)).1;
    let put = ask(&["put", "a", "apple"]);
    assert!(put.starts_with("committed at"), "{put}");

    let home = console.ask("tenants 90", 1);
    let to = if home.contains("s91") { "92" } else { "91" };
    let moved = |by: &tempfile::TempDir| lodge(by.path(), &charters, &["move", "shop", to]);
    let refused = (false, "oleaph: the directory refused".to_owned());
    assert_eq!(moved(&ann), refused, "no steward");
    assert_eq!(moved(&agent), (true, format!("ok: shop is on s{to}")));
    let shown = console.ask("tenants 90", 1);
    assert!(shown.contains(&format!("shop s{to} open")), "{shown}");
    let changed = ask(&["put", "b", "pear"]);
    assert!(changed.starts_with("committed at"), "{changed}");
    let both = ask(&["get", "a", "get", "b"]);
    assert!(both.starts_with("a = apple\nb = pear\n"), "{both}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_steward_gives_a_space_a_shard_to_itself() {
    let [node, ann, agent] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &agent].map(|dir| key_of(dir.path()));
    let steward = principal_of(agent.path());
    let (mut console, charters) = landlord(node.path(), &keys, Some(&steward));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let opens = |name| assert!(lodge(ann.path(), &charters, &["open", name]).0, "{name}");
    opens("shop");
    let ask = |ops: &[&str]| ask(ann.path(), &charters, ("shop", ops)).1;
    let put = ask(&["put", "a", "apple"]);
    assert!(put.starts_with("committed at"), "{put}");
    // Nobody shared 92, and nobody is to.
    let reserve = ["reserve", "shop", "92"];
    let untold = (false, "oleaph: the directory refused".to_owned());
    assert_eq!(lodge(agent.path(), &charters, &reserve), untold);
    assert_eq!(console.ask("tenant 90 stand 92", 1), "ok", "told of");
    let reserved = lodge(agent.path(), &charters, &reserve);
    assert_eq!(reserved, (true, "ok: shop has s92 to itself".to_owned()));
    for name in ["game", "blog"] {
        opens(name);
    }
    let owner = principal_of(ann.path());
    let homes = [("t1 shop", 92), ("t2 game", 91), ("t3 blog", 91)];
    let homes = homes.map(|(name, shard)| format!("{name} s{shard} open {owner}"));
    assert_eq!(console.ask("tenants 90", 3), homes.join("\n"));
    let refused = console.ask("tenant 90 reserve 2 92", 1);
    assert!(refused.contains("s92 holds other spaces"), "{refused}");
    let changed = ask(&["put", "b", "pear"]);
    assert!(changed.starts_with("committed at"), "{changed}");
    let both = ask(&["get", "a", "get", "b"]);
    assert!(both.starts_with("a = apple\nb = pear\n"), "{both}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# a node agrees only if it was started with `--founding <n>`, and to at most
//# `<n>` shards
#[test]
fn a_node_founds_a_shard_for_a_space_and_brings_it_there() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let keys = [key_of(ann.path())];
    let (mut console, charters, args) = hosting(
        node.path(),
        &keys,
        ("steward OWN", "100 0"),
        &["--founding", "1"],
    );
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert_eq!(console.ask("tenant 90 stand 92", 1), "ok", "told of");
    // The directory leads whoever opens it to the shards that come later.
    let directory = &charters[..1];
    assert!(lodge(ann.path(), directory, &["open", "shop"]).0, "opened");
    let ask = |ops: &[&str]| ask(ann.path(), directory, ("shop", ops)).1;
    let put = ask(&["put", "a", "apple"]);
    assert!(put.starts_with("committed at"), "{put}");

    let taken = console.ask("tenant 90 reserve 1 92 like 91", 1);
    assert_eq!(taken, "error: s92 is there already, or is to be");
    let found = console.ask("tenant 90 reserve 1 93 like 91", 1);
    assert_eq!(found, "ok", "asked");
    let owner = principal_of(ann.path());
    let there = format!("t1 shop s93 open {owner}");
    let mut shown = String::new();
    // The key, the consent, the committee, the start and the move take a round
    // each at worst.
    let is_there = console.rounds_until("endorse follow errand", |console| {
        shown = console.ask("tenants 90", 1);
        shown == there
    });
    assert!(is_there, "{shown}\n{}", console.ask("tenant 90 shards", 3));
    let told = "s91 epoch 0 shared\ns92 epoch 0\ns93 epoch 0 only t1";
    comes_to(&mut console, ("tenant 90 shards", 3), told);
    let read = |by: &dyn Fn(&[&str]) -> String| by(&["get", "a"]).lines().next().map(str::to_owned);
    assert_eq!(read(&ask).as_deref(), Some("a = apple"));
    let changed = ask(&["put", "a", "pear"]);
    assert!(changed.starts_with("committed at"), "{changed}");

    // It founds one only, however many it is asked for.
    assert_eq!(console.ask("tenant 90 share 94 like 91", 1), "ok", "asked");
    drop(console.ask("after errand", 1));
    drop(console.ask("after errand", 1));
    let more = format!("{told}\ns94 wanted beside s91");
    assert_eq!(console.ask("tenant 90 shards", 4), more);
    assert!(console.quit().is_empty(), "nothing more");

    // It holds the new shard when it starts again, as those of its charters.
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let mut again = Console::start(&args, node.path());
    assert_eq!(read(&ask).as_deref(), Some("a = pear"));
    let last = ask(&["put", "a", "plum"]);
    assert!(last.starts_with("committed at"), "{last}");
    assert_eq!(again.ask("tenants 90", 1), there);
    drop(again.quit());
}

//= docs/shared-shards.md#give-a-space-a-shard-of-its-own
//# goes by itself within a minute or so after the space moved away or was
//# erased
#[test]
fn a_node_deletes_the_shard_it_founded_for_a_space_that_is_erased() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let keys = [key_of(ann.path())];
    let let_one = ["--founding", "1"];
    let (mut console, charters, args) =
        hosting(node.path(), &keys, ("steward OWN", "100 0"), &let_one);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let directory = &charters[..1];
    assert!(lodge(ann.path(), directory, &["open", "shop"]).0, "opened");
    let found = console.ask("tenant 90 reserve 1 93 like 91", 1);
    assert_eq!(found, "ok", "asked");
    let is_there = console.rounds_until("endorse follow errand", |console| {
        console.ask("tenants 90", 1).contains("s93 open")
    });
    assert!(is_there, "{}", console.ask("tenant 90 shards", 2));
    // What the node keeps of the shard `id`: its journal, what it started from,
    // and the keys it votes with there.
    let kept = |id: u64| {
        let bft = node.path().join("bft");
        let places = [
            bft.join(id.to_string()),
            bft.join(format!("{id}.birth")),
            bft.join(format!("{id}.keys")),
            node.path().join("votes").join(id.to_string()),
        ];
        places.map(|place| place.exists())
    };
    assert_eq!(kept(93), [true; 4]);
    let early = console.ask("tenant 90 remove 93", 1);
    let holds = "error: s93 holds spaces, or is yet to erase some";
    assert_eq!(early, holds);
    let never = console.ask("tenant 90 remove 91", 1);
    assert_eq!(never, "error: s91 was not founded beside another");

    // Another waits until there is room for it, which its owner makes.
    assert_eq!(console.ask("tenant 90 share 94 like 91", 1), "ok", "asked");
    assert!(lodge(ann.path(), directory, &["erase", "shop"]).0, "erased");
    let is_deleted = console.rounds_until("endorse follow errand", |_| kept(93) == [false; 4]);
    assert!(is_deleted, "{:?}", kept(93));
    let is_shared = console.rounds_until("endorse follow errand", |console| {
        console.ask("tenant 90 shards", 2) == "s91 epoch 0 shared\ns94 epoch 0 shared"
    });
    assert!(is_shared, "{}", console.ask("tenant 90 shards", 2));
    assert_eq!(kept(94), [true; 4]);
    let used = console.ask("tenant 90 share 93 like 91", 1);
    assert_eq!(used, "error: s93 was removed, and its id is not used again");
    assert!(console.quit().is_empty(), "nothing more");

    // It starts it no more, though the one it was founded beside hands it on
    // again.
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let mut again = Console::start(&args, node.path());
    drop(again.ask("after follow", 1));
    assert_eq!(kept(93), [false; 4], "not again");
    assert_eq!(again.ask("tenant 90 remove 94", 1), "ok", "a steward's");
    let is_gone = again.rounds_until("endorse follow errand", |_| kept(94) == [false; 4]);
    assert!(is_gone, "{:?}", kept(94));
    assert_eq!(again.ask("tenant 90 shards", 1), "s91 epoch 0 shared");
    assert!(again.quit().is_empty(), "nothing more");
}

/// How many rounds of a chore, a tenth of a second apart, it may take a node
/// to bring a space to where it goes: less than there is between two rounds of
/// errands that nobody waits for.
const BRINGS: usize = 60;

/// How many rounds of a chore, a tenth of a second apart, it may take a node to
/// see that a shard is busy, which it counts a minute at a time: one that never
/// does fails the test well before a mutation test's clock runs out.
const SEES_BUSY: usize = 3000;

#[test]
fn a_node_moves_a_space_off_a_busy_shard_by_itself() {
    let [node, ann] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let (mut console, charters) = letting(node.path(), &[key_of(ann.path())], (None, "0 2"));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let names = ["shop", "game"];
    for name in names {
        assert!(lodge(ann.path(), &charters, &["open", name]).0, "{name}");
    }
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");

    // Both write as much as the shard lets them, and more.
    let busy = |shown: &str| shown.matches("s91 open").count() == names.len();
    let (stop, stopped) = mpsc::channel::<()>();
    let (who, told) = (ann.path(), &charters);
    let write = move || {
        while stopped.try_recv() == Err(TryRecvError::Empty) {
            for name in names {
                let _busy = ask(who, told, (name, &["put", "a", "apple"]));
            }
        }
    };
    let relieved = |asked: &mut Console| !busy(&asked.ask("tenants 90", names.len()));
    let is_relieved = thread::scope(|writers| {
        let _writer = writers.spawn(write);
        // Dropped once it is, or fails, which stops the writer.
        let _stop = stop;
        console.rounds_within("errand", SEES_BUSY, relieved)
    });
    assert!(is_relieved, "nobody moves either");
    let mut moved = String::new();
    let is_moved = console.rounds_within("reap", BRINGS, |asked| {
        moved = asked.ask("tenants 90", names.len());
        moved.contains("s92 open")
    });
    assert!(is_moved, "at once: {moved}");
    assert_eq!(moved.matches("s91 open").count(), 1, "{moved}");
    for name in names {
        let shown = ask(ann.path(), &charters, (name, &["get", "a"])).1;
        assert_eq!(shown.lines().next(), Some("a = apple"), "{name}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// The directory places a space where the fewest are, but on no shard that
/// is nearly full, as its member finds.
#[test]
fn a_node_opens_no_space_on_a_shard_that_is_nearly_full() {
    let node = tempfile::tempdir().unwrap();
    let (mut console, charters) = letting(node.path(), &[], (None, "100 0 32MiB 1KiB"));
    for shard in [91, 92] {
        let shared = console.ask(&format!("tenant 90 share {shard}"), 1);
        assert_eq!(shared, "ok", "{shard}");
    }
    let mut opened = 0..;
    let mut open = || {
        lodge(
            node.path(),
            &charters,
            &["open", &format!("n{}", opened.next().unwrap())],
        )
        .0
    };
    assert!(open(), "opened");
    let apples = "apple".repeat(200);
    let put = ask(node.path(), &charters, ("n0", &["put", "a", &apples])).1;
    assert!(put.starts_with("committed at"), "{put}");

    // One more a round: as many on each, until the first is known to be full.
    let mut shown = String::new();
    let mut count = 1;
    let is_avoided = console.rounds_until("endorse follow errand", |asked| {
        assert!(open(), "opened");
        count += 1;
        shown = asked.ask("tenants 90", count);
        let [east, west] = ["s91", "s92"].map(|shard| shown.matches(shard).count());
        west > east + 1
    });
    assert!(is_avoided, "{shown}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_moves_a_space_off_a_shard_that_is_about_to_be_full() {
    let node = tempfile::tempdir().unwrap();
    let (mut console, charters) = letting(node.path(), &[], (None, "100 0 32MiB 1KiB"));
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let names = [("shop", 400), ("game", 580)];
    for (name, _) in names {
        assert!(lodge(node.path(), &charters, &["open", name]).0, "{name}");
    }
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");
    for (name, bytes) in names {
        let put = ask(
            node.path(),
            &charters,
            (name, &["put", "a", &"v".repeat(bytes)]),
        )
        .1;
        assert!(put.starts_with("committed at"), "{put}");
    }

    let mut shown = String::new();
    let is_moved = console.rounds_until("endorse follow errand", |asked| {
        shown = asked.ask("tenants 90", names.len());
        shown.contains("shop s92 open")
    });
    assert!(is_moved, "the least that makes room: {shown}");
    assert!(shown.contains("game s91 open"), "{shown}");
    let held = ask(node.path(), &charters, ("shop", &["get", "a"])).1;
    assert!(held.starts_with("a = vvv"), "{held}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#empty-a-shard
//# The directory's nodes move those that are there to the other shared shards,
//# many at a time, but fill none of these to 80% or more.
#[test]
fn a_node_moves_the_spaces_off_a_shard_that_is_to_be_empty() {
    let node = tempfile::tempdir().unwrap();
    let (mut console, charters) = landlord(node.path(), &[], None);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let names = ["shop", "game", "blog"];
    for name in names {
        assert!(lodge(node.path(), &charters, &["open", name]).0, "{name}");
        let put = ask(node.path(), &charters, (name, &["put", "a", name])).1;
        assert!(put.starts_with("committed at"), "{put}");
    }
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");
    assert_eq!(console.ask("tenant 90 empty 91", 1), "ok", "emptied");
    let shards = "s91 epoch 0 emptying\ns92 epoch 0 shared";
    assert_eq!(console.ask("tenant 90 shards", 2), shards);

    let mut shown = String::new();
    let have_left = console.rounds_until("endorse follow errand", |asked| {
        shown = asked.ask("tenants 90", names.len());
        shown.matches(" s92 open ").count() == names.len()
    });
    assert!(have_left, "{shown}");
    for name in names {
        let held = ask(node.path(), &charters, (name, &["get", "a"])).1;
        assert!(held.starts_with(&format!("a = {name}")), "{held}");
    }
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared again");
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

//= docs/shared-shards.md#set-it-up
//# clients need only the directory's charter
#[test]
fn the_directory_s_charter_leads_to_shards_whose_committees_changed() {
    let [node, ann, bob] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let keys = [&ann, &bob].map(|dir| key_of(dir.path()));
    let (mut console, charters) = landlord(node.path(), &keys, None);
    assert_eq!(console.ask("tenant 90 shards", 1), "no shard");
    let unknown = console.ask("tenant 90 stand 93", 1);
    assert_eq!(unknown, "error: no charter here tells where s93 stands");
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert_eq!(console.ask("tenant 90 stand 92", 1), "ok", "told of");
    let told = "s91 epoch 0 shared\ns92 epoch 0";
    assert_eq!(console.ask("tenant 90 shards", 2), told);

    let directory = &charters[..1];
    let opens = |who: &tempfile::TempDir, name: &str| {
        let opened = (true, format!("ok: {name} is open"));
        assert_eq!(lodge(who.path(), directory, &["open", name]), opened);
        let (_, wrote) = ask(who.path(), directory, (name, &["put", "a", name]));
        assert!(wrote.starts_with("committed at"), "{wrote}");
    };
    opens(&ann, "shop");
    let taken = console.ask("tenant 90 stand 91", 1);
    let why = "error: s91 stands somewhere already, and holds spaces";
    assert_eq!(taken, why);

    renew(&mut console, node.path(), 91);
    let shards = ("tenant 90 shards", 2);
    comes_to(&mut console, shards, "s91 epoch 1 shared\ns92 epoch 0");
    opens(&bob, "game");

    // Another committee of the directory tells the shards of each other's.
    renew(&mut console, node.path(), 90);
    renew(&mut console, node.path(), 92);
    comes_to(&mut console, shards, "s91 epoch 1 shared\ns92 epoch 1");
    assert_eq!(console.ask("tenant 90 reserve 2 92", 1), "ok", "moves");
    let moved = format!("t2 game s92 open {}", principal_of(bob.path()));
    comes_to(&mut console, ("tenants 90", 2), &moved);
    let (_, held) = ask(bob.path(), directory, ("game", &["get", "a"]));
    assert!(held.starts_with("a = game"), "{held}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Runs the node's errands until what it answers to `asked`, so many lines,
/// ends with `last`.
fn comes_to(console: &mut Console, asked: (&str, usize), last: &str) {
    let shown = awaited(console, "endorse follow errand", asked, |shown| {
        shown.ends_with(last)
    });
    assert!(shown.ends_with(last), "{shown}");
}

/// Has the one member of s`shard`, whose files are in `dir`, go on under
/// another key in epoch 1.
fn renew(console: &mut Console, dir: &Path, shard: u64) {
    let file = dir.join("proposal");
    let file = file.to_str().unwrap();
    let change = renewal(console, shard);
    std::fs::write(file, &change).unwrap();
    let endorsement = console.ask(&format!("endorse {file}"), 1);
    std::fs::write(file, format!("{change}{endorsement}\n")).unwrap();
    let changed = console.ask(&format!("change {file}"), 1);
    let on = format!("ok: s{shard} goes on in epoch 1");
    assert_eq!(changed, on, "changed");
}

//= docs/backup.md#restore-a-bft-space
//# Shards that [spaces share](shared-shards.md) are taken out one by one.
//= docs/backup.md#restore-a-bft-space
//# It works for any moment at which that shard already knew the other.
#[test]
fn shards_that_spaces_share_are_taken_back_to_a_moment_one_by_one() {
    let [node, states] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let rules = ("steward OWN", "100 0");
    let more = ["--archive", archive, "--founding", "1"];
    let (mut console, charters, _args) = hosting(node.path(), &[], rules, &more);
    let directory = &charters[..1];
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    for name in ["shop", "game"] {
        assert!(lodge(node.path(), directory, &["open", name]).0, "{name}");
        let put = ask(node.path(), directory, (name, &["put", "a", name])).1;
        assert!(put.starts_with("committed at"), "{put}");
    }
    let early = shard_past(&mut console, &[archive], ("s91", ""));
    let found = console.ask("tenant 90 reserve 2 93 like 91", 1);
    assert_eq!(found, "ok", "asked");
    let is_there = console.rounds_until("endorse follow errand", |console| {
        console.ask("tenants 90", 2).contains("game s93 open")
    });
    assert!(is_there, "{}", console.ask("tenants 90", 2));
    let before = shard_past(&mut console, &[archive], ("s91", ""));
    let then = shard_past(&mut console, &[archive], ("s91", &before));
    for name in ["shop", "game"] {
        drop(ask(node.path(), directory, (name, &["put", "a", "pear"])));
    }
    for shard in ["s91", "s93"] {
        let _until = shard_past(&mut console, &[archive], (shard, &then));
    }
    assert!(console.quit().is_empty(), "nothing more");
    // Each as it was, without the other.
    for (shard, own, other) in [("91", "shop", "93"), ("93", "game", "91")] {
        let to = states.path().join(shard);
        let taken = (then.as_str(), to.as_path());
        let (done, said) = rewind(&[archive], &charters[1], taken, &["--shard", shard]);
        assert!(done, "{said}");
        assert!(said.starts_with(&format!("# s{shard} as it was")), "{said}");
        assert!(!said.contains(&format!("s{other}")), "{said}");
        assert!(tells(&to, own), "{shard} holds what it held");
        assert!(!tells(&to, "pear"), "{shard} holds nothing of later");
    }
    let to = states.path().join("none");
    for (moment, shard, why) in [
        (&then, "94", "did not know s94 by then"),
        (&early, "93", "did not know s93 by then"),
    ] {
        let taken = (moment.as_str(), to.as_path());
        let (done, said) = rewind(&[archive], &charters[1], taken, &["--shard", shard]);
        assert!(!done && said.contains(why), "{said}");
    }
}

//= docs/shared-shards.md#take-a-space-back
//# The space then holds what it held at that moment
//= docs/shared-shards.md#take-a-space-back
//# the other spaces on its shard stay as they are
#[test]
fn the_owner_takes_a_space_back_to_a_moment_and_forward_again() {
    let [node, ann, states] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let rules = ("steward OWN", "100 0");
    let (mut console, charters, _args) = hosting(node.path(), &[], rules, &["--archive", archive]);
    let directory = &charters[..1];
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    let on = |name: &str, ops: &[&str]| ask(ann.path(), directory, (name, ops)).1;
    let puts = |name: &str, key: &str, value: &str| {
        let put = on(name, &["put", key, value]);
        assert!(put.starts_with("committed at"), "{name}: {put}");
    };
    for name in ["shop", "game"] {
        assert!(lodge(ann.path(), directory, &["open", name]).0, "{name}");
        puts(name, "a", "apple");
    }
    let before = shard_past(&mut console, &[archive], ("s91", ""));
    let then = next_second(&mut console, archive, &before);
    for name in ["shop", "game"] {
        puts(name, "a", "pear");
        puts(name, "b", "plum");
    }
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");

    let restore = |at: &str| lodge(ann.path(), directory, &["restore", "shop", "--at", at]);
    let (is_back, said) = restore(&then);
    assert!(is_back, "{said}");
    let (_, undo) = said.rsplit_once("--at ").unwrap();
    let held = on("shop", &["get", "a", "get", "b"]);
    assert!(held.starts_with("a = apple\nb = (none)"), "{held}");
    let other = on("game", &["get", "a", "get", "b"]);
    assert!(other.starts_with("a = pear\nb = plum\n"), "{other}");
    puts("shop", "c", "fig");

    let (is_undone, said) = restore(undo);
    assert!(is_undone, "{said}");
    let held = on("shop", &["get", "a", "get", "b", "get", "c"]);
    assert!(held.starts_with("a = pear\nb = plum\nc = (none)"), "{held}");
    puts("shop", "c", "fig");
    let (is_kept, why) = lodge(ann.path(), directory, &["restore", "shop", "--cancel"]);
    assert!(!is_kept, "nothing to cancel: {why}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// One of the four nodes that held the space keeps an archive, and one of them has
/// stopped since. The shard that takes it back is on a node that has no record.
//= docs/shared-shards.md#take-a-space-back
//# If its nodes are not the ones that keep the archive, they need
//# the keys of those with `--client`, as [above](#set-it-up).
#[test]
fn a_space_comes_back_on_other_nodes_from_the_one_archive_there_is() {
    let [host, ann, states] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let (host, four) = (host.path(), Four::new());
    let (own, ann_key) = (key_of(host), key_of(ann.path()));
    let steward = format!("shard 90\nsteward {}\n", principal_of(host));
    let (listen, directory) = chartered(host, &host.join("directory"), &steward);
    let west = host.join("west");
    let member = alone(host, 92, &listen);
    std::fs::write(&west, format!("shard 92\nshared 90 100 0\n{member}")).unwrap();

    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let knows = ["--charter", &directory, "--client", &ann_key];
    let more = [None, None, Some(["--archive", archive]), None];
    let more = more.map(|archive| [&knows[..], archive.as_ref().map_or(&[], |all| all)].concat());
    let mut members = four.start("shard 91\nshared 90 100 0\n", &own, more);
    let [east, ..] = four.each("charter");
    let keys: Vec<_> = four.homes().map(key_of).collect();
    let mut args = vec!["--id", "1", "--listen", &listen, "--bft", &directory];
    args.extend(["--bft", west.to_str().unwrap(), "--charter", &east]);
    let clients = keys.iter().chain([&ann_key]);
    args.extend(clients.flat_map(|key| ["--client", key]));
    let mut console = Console::start(&args, host);
    let vouchers = console.ask("vouchers", 4);
    let peer = vouchers.lines().take(2).collect::<Vec<_>>().join("\n");
    believe(&mut console, host, (92, 0), &peer);
    believe_together(&mut members, host, (91, 0), &peer);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");

    let directory = std::slice::from_ref(&directory);
    let on = |ops: &[&str]| ask(ann.path(), directory, ("shop", ops)).1;
    let (is_open, said) = lodge(ann.path(), directory, &["open", "shop"]);
    assert!(is_open, "{said}");
    assert!(on(&["put", "a", "apple"]).starts_with("committed at"));
    let before = shard_past(&mut members[2], &[archive], ("s91", ""));
    let then = next_second(&mut members[2], archive, &before);
    assert!(on(&["put", "a", "pear"]).starts_with("committed at"));
    let stopped = members.pop().unwrap();
    assert!(stopped.quit().is_empty(), "nothing more");
    assert_eq!(console.ask("tenant 90 share 92", 1), "ok", "shared too");

    let (is_back, said) = lodge(
        ann.path(),
        directory,
        &["restore", "shop", "--at", &then],
    );
    assert!(is_back, "{said}");
    let held = on(&["get", "a"]);
    assert!(held.starts_with("a = apple"), "{held}");
    assert!(console.ask("tenants 90", 1).contains("shop s92 "), "there");
    for console in members.into_iter().chain([console]) {
        assert!(console.quit().is_empty(), "nothing more");
    }
}

/// Has the directory begin `step` once no step before it is still going on: a
/// space is open where it came to a little before the shard that it left has
/// erased it.
fn sets_off(console: &mut Console, step: &str) {
    let mut answer = String::new();
    let has_begun = console.rounds_until("errand", |console| {
        answer = console.ask(&format!("tenant 90 {step}"), 1);
        answer == "ok"
    });
    assert!(has_begun, "{step}: {answer}");
}

//= docs/backup.md#replace-a-shared-shard
//# Clients need no change, and the owners of the spaces do nothing.
//= docs/backup.md#replace-a-shared-shard
//# One that had left is untouched, and its old copy on shard 93 is deleted.
#[test]
fn spaces_go_on_in_a_shard_that_was_restored_in_place_of_theirs() {
    let [node, states] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let archive = states.path().join("archive");
    let archive = archive.to_str().unwrap();
    let rules = ("steward OWN", "100 0");
    let more = ["--archive", archive];
    let (mut console, charters, args) = hosting(node.path(), &[], rules, &more);
    let directory = &charters[..1];
    let on = |name: &str, ops: &[&str]| ask(node.path(), directory, (name, ops)).1;
    let puts = |name: &str, value: &str| {
        let put = on(name, &["put", "a", value]);
        assert!(put.starts_with("committed at"), "{name}: {put}");
    };
    let holds = |name: &str, value: &str| {
        let got = on(name, &["get", "a"]);
        assert!(got.starts_with(&format!("a = {value}")), "{name}: {got}");
    };
    for shard in ["91", "92"] {
        assert_eq!(console.ask(&format!("tenant 90 share {shard}"), 1), "ok");
    }
    for name in ["shop", "game", "news"] {
        assert!(lodge(node.path(), directory, &["open", name]).0, "{name}");
        puts(name, "apple");
    }
    let own = principal_of(node.path());
    let listed = |[shop, game, news]: [&str; 3]| {
        format!("t1 shop {shop} {own}\nt2 game {game} {own}\nt3 news {news} {own}")
    };
    // Two on the shard that will be gone.
    for (tenant, shard) in [(1, 91), (2, 91), (3, 92)] {
        let _moved = console.ask(&format!("tenant 90 move {tenant} {shard}"), 1);
    }
    let two = listed(["s91 open", "s91 open", "s92 open"]);
    comes_to(&mut console, ("tenants 90", 3), &two);
    let before = shard_past(&mut console, &[archive], ("s91", ""));
    let then = shard_past(&mut console, &[archive], ("s91", &before));

    // One is changed since, one leaves, and one comes.
    puts("shop", "pear");
    sets_off(&mut console, "move 2 92");
    sets_off(&mut console, "move 3 91");
    let since = listed(["s91 open", "s92 open", "s91 open"]);
    comes_to(&mut console, ("tenants 90", 3), &since);
    puts("game", "plum");
    // The directory hears that s91 erased the one that left: otherwise s93 is
    // told so with the rest that s91 was asked, and there is nothing to clear.
    for chore in ["errand", "errand"] {
        console.after(chore);
    }
    let _until = shard_past(&mut console, &[archive], ("s91", &then));
    assert!(console.quit().is_empty(), "nothing more");

    let taken = (then.as_str(), states.path());
    let (done, restored) = rewind(&[archive], &charters[1], taken, &["--shard", "91"]);
    assert!(done, "{restored}");
    let member = alone(node.path(), 93, &args[3]);
    let charter = states.path().join("93");
    let lines = format!("shard 93\nshared 90 100 0\n{restored}{member}");
    std::fs::write(&charter, lines).unwrap();
    let again = args.iter().map(|arg| {
        if *arg == charters[1] {
            charter.to_str().unwrap()
        } else {
            arg.as_str()
        }
    });
    let again: Vec<_> = again.collect();
    let mut later = Console::start(&again, node.path());
    let vouchers = later.ask("vouchers", 6);
    let peers: Vec<_> = vouchers.lines().collect();
    believe(&mut later, node.path(), (93, 0), &peers[..2].join("\n"));
    assert_eq!(later.ask("tenant 90 stand 93", 1), "ok");
    let domain = peers.iter().find(|line| line.starts_with("peer 93 "));
    let domain = domain.and_then(|line| line.split(' ').next_back()).unwrap();
    let replace = format!("replace 91 93 {domain}");
    believe(&mut later, node.path(), (90, 0), &replace);

    let on_again = listed(["s93 open", "s92 open", "s93 lost"]);
    comes_to(&mut later, ("tenants 90", 3), &on_again);
    holds("shop", "apple");
    holds("game", "plum");
    for name in ["shop", "game"] {
        puts(name, "fig");
        holds(name, "fig");
    }
    let shown = later.ask("tenant 90 shards", 2);
    assert_eq!(shown, "s92 epoch 0 shared\ns93 epoch 0 shared");
    // The directory had it erase what it held of the one that left.
    let (mut round, mut until) = (0, String::new());
    let is_cleared = later.rounds_until("errand", |later| {
        round += 1;
        until = shard_past(later, &[archive], ("s90", &until));
        let to = states.path().join(format!("directory-{round}"));
        let (was_taken, said) = rewind(&[archive], &charters[0], (&until, &to), &[]);
        assert!(was_taken, "{said}");
        tells(&to, "tenants/clearing/")
    });
    assert!(is_cleared, "s93 keeps what left before");
    // That can come back.
    sets_off(&mut later, "move 2 93");
    let back = listed(["s93 open", "s93 open", "s93 lost"]);
    comes_to(&mut later, ("tenants 90", 3), &back);
    holds("game", "fig");
    let lost = on("news", &["get", "a"]);
    assert!(lost.contains("was lost with the shard"), "{lost}");
    assert!(lodge(node.path(), directory, &["erase", "news"]).0);
    assert!(later.quit().is_empty(), "nothing more");
}
