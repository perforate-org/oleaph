//! Apps a controller installs on a space that a committee keeps.

use oleaph_storage::Edition;

use super::super::migrations::unchanged;
use super::super::{GUEST, WEB_GUEST, committee_of_one, edition_of, http, on_ledger, took};
use crate::{Console, ask_for, principal_of};

/// Tries, switches to and goes back from another version of `shop`, an app
/// of `ledger` which runs the version `first` and that the node of `console` answers for at `addr`, by what
/// `apps` changes.
///
/// The versions meet the web in different ways, which a node asks the shards
/// of now and then, so it answers as before until it asks again.
fn turned_on_ledger(
    (console, addr): (&mut Console, &str),
    first: &str,
    apps: impl Fn(&[&str]) -> (bool, String),
) {
    let (old, new) = (edition_of(first), edition_of(WEB_GUEST));
    let of = |version: Edition| {
        let done = format!("ok: ledger's shards installed it: version {version} of shop");
        (true, done)
    };
    let kept = (true, format!("live {old}\ntried {new}"));
    let echoed = || http(addr, "GET", "/ledger/shop/echo?arg=a", "");
    let runs = |answer: &str| answer.ends_with("\r\n\r\na");
    assert_eq!(apps(&["try", "shop", WEB_GUEST]), of(new), "tried");
    assert_eq!(apps(&["versions", "shop"]), kept, "beside");
    let as_it_was = echoed();
    assert!(runs(&as_it_was), "{as_it_was}");
    assert_eq!(apps(&["switch", "shop", &new.to_string()]), of(new), "on");
    let other = echoed();
    assert!(!runs(&other), "{other}");
    assert_eq!(apps(&["rollback", "shop"]), of(old), "back");
    let mut again = String::new();
    let turned = console.rounds_until("send", |_| {
        again = echoed();
        runs(&again)
    });
    assert!(turned, "{again}");
    assert_eq!(apps(&["versions", "shop"]), kept, "as before");
    let refused = |rest: &[&str], says: &str| {
        let (done, why) = apps(rest);
        assert!(!done && why.contains(says), "{rest:?}: {why}");
    };
    refused(&["rollback", "shop"], "no version of shop from before");
    refused(&["versions", "lost"], "lost is not installed");
    let (_, history) = apps(&["history", "shop"]);
    let changes: Vec<_> = history.lines().map(|line| line.split_once("Z ")).collect();
    let expected = [
        format!("switched {old} controller "),
        format!("switched {new} controller "),
        format!("tried {new} controller "),
        format!("live {old} controller "),
    ];
    assert_eq!(changes.len(), expected.len(), "{history}");
    for (change, start) in changes.iter().zip(&expected) {
        let tells = change.is_some_and(|(_, what)| what.starts_with(start));
        assert!(tells, "{history}");
    }
    refused(&["try", "lost", WEB_GUEST], "no app of that name");
}

/// How many rounds of a chore, a tenth of a second apart, it may take a node
/// to wake a BFT shard whose app asked for something due. With many more, the
/// heights that such a shard makes now and then for other reasons would do as
/// well, and hide a node that wakes none.
const WAKES: usize = 200;

#[test]
fn a_controller_installs_on_a_bft_space() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let stranger_dir = tempfile::tempdir().unwrap();
    let keys = (client_dir.path(), stranger_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let charter = charter.as_str();
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    assert_eq!(
        console.ask(&format!("install ledger shop {GUEST}"), 1),
        "error: ledger's apps are its controllers' to install, with `oleaph apps`",
        "not the console's"
    );
    let ledger = |command: &str, joins: &std::path::Path, rest: &[&str]| {
        on_ledger((command, joins, charter), rest)
    };
    let ours = client_dir.path();

    let installed = (true, "ok: ledger's shards installed it".to_owned());
    let install = |app: &str, file: &str| ledger("apps", ours, &["install", app, file]);
    let first = unchanged(dir.path());
    assert_eq!(install("shop", &first), took("shop", &first));
    let refused = |command: &str, joins: &std::path::Path, rest: &[&str], says: &str| {
        let (done, why) = ledger(command, joins, rest);
        assert!(!done && why.contains(says), "{rest:?}: {why}");
    };
    let set = http(&addr, "POST", "/ledger/shop/set-get?key=k&arg=v", "");
    assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
    let echoed = http(&addr, "GET", "/ledger/shop/echo?arg=a&arg=b", "");
    assert!(echoed.ends_with("\r\n\r\nab"), "{echoed}");
    assert_eq!(install("web", WEB_GUEST), took("web", WEB_GUEST));
    let counted = http(&addr, "POST", "/ledger/web/count", "");
    assert!(counted.ends_with("\r\n\r\n1"), "{counted}");
    let count = http(&addr, "GET", "/ledger/web/count", "");
    assert!(count.ends_with("\r\n\r\n1"), "its handler reads: {count}");
    drop(http(&addr, "POST", "/ledger/web/later", "1"));
    let rang = console.rounds_within("send", WAKES, |_| {
        http(&addr, "GET", "/ledger/web/count", "").ends_with("\r\n\r\n11")
    });
    assert!(rang, "its handler adds ten");
    // Nothing but its timer wakes the shard for a job's next round: reads
    // make no block.
    let began = http(&addr, "POST", "/ledger/web/every", "");
    assert!(began.ends_with("\r\n\r\ndone"), "{began}");
    let twice = console.rounds_within("send", WAKES, |_| {
        let counting = http(&addr, "GET", "/ledger/web/count", "");
        let sum = counting.rsplit("\r\n").next().unwrap();
        sum.parse::<i64>().unwrap() >= 211
    });
    assert!(twice, "a second apart");
    drop(http(&addr, "DELETE", "/ledger/web/every", ""));
    turned_on_ledger((&mut console, &addr), &first, |rest| {
        ledger("apps", ours, rest)
    });
    refused("apps", ours, &["install", "shop", charter], "no such app");
    let module = dir.path().join("module.wasm");
    std::fs::write(&module, b"\0asm\x01\0\0\0").unwrap();
    let module = module.to_str().unwrap();
    refused(
        "apps",
        ours,
        &["install", "shop", module],
        "not a component",
    );
    // Of no controller's.
    let stranger = stranger_dir.path();
    refused(
        "apps",
        stranger,
        &["writers", "apps"],
        "does not let the sender",
    );
    let (wrote, shown) = ledger("client", ours, &["put", "a", "1"]);
    assert!(wrote, "nothing changed: {shown}");
    assert_eq!(ledger("apps", ours, &["writers", "apps"]), installed);
    let daemon = format!("bot={}", principal_of(ours));
    assert_eq!(ledger("apps", ours, &["daemons", &daemon]), installed);
    let aborted = (true, "aborted: try again".to_owned());
    assert_eq!(
        ledger("client", ours, &["put", "a", "2"]),
        aborted,
        "only apps write now"
    );
    let app_set = http(&addr, "POST", "/ledger/shop/set-get?key=k&arg=w", "");
    assert!(app_set.starts_with("HTTP/1.1 200 "), "an app: {app_set}");
    assert!(console.quit().is_empty(), "nothing more");
}
