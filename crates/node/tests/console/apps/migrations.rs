//! An app whose data changes its format while it runs.

use std::fmt::Write as _;

use oleaph_data::Map;

use super::deploying::{built, checkout};
use super::{
    GUEST, committee_of_one, edition_of, http, http_until, on_ledger, registered_committee,
};
use crate::ledger::split_ledger;
use crate::{Console, OLEAPH, ask_for, once};

/// The guest with its `from`, wherever that is, as `to`, of the same length: a
/// version of it that differs in this alone.
fn version(dir: &std::path::Path, name: &str, (from, to): (&str, &str)) -> String {
    assert_eq!(from.len(), to.len(), "the lengths in the body stay");
    let mut body = std::fs::read(GUEST).unwrap();
    let windows = body.windows(from.len()).enumerate();
    let found: Vec<_> = windows
        .filter_map(|(at, bytes)| (bytes == from.as_bytes()).then_some(at))
        .collect();
    assert!(!found.is_empty(), "{from}");
    for at in found {
        for (kept, byte) in body.iter_mut().skip(at).zip(to.bytes()) {
            *kept = byte;
        }
    }
    let file = dir.join(name);
    std::fs::write(&file, body).unwrap();
    file.to_str().unwrap().to_owned()
}

/// The guest as it was before its data changed its format, which it does not
/// say then.
pub(crate) fn unchanged(dir: &std::path::Path) -> String {
    let without = ("oleaph:migrations", "oleaph:unspecific");
    version(dir, "old.wasm", without)
}

/// `key` as a part of a URL.
fn escaped(key: &[u8]) -> String {
    key.iter().fold(String::new(), |mut escaped, byte| {
        write!(escaped, "%{byte:02X}").unwrap();
        escaped
    })
}

/// The key of how long `name` waits, as a part of a URL.
pub(crate) fn waits_of(name: &str) -> String {
    escaped(&Map::<String, u64>::named("waits").key(&name.to_owned()))
}

/// What `migrations` tells of the shop.
fn told(console: &mut Console) -> String {
    let first = console.ask("migrations default shop", 1);
    let mut lines = vec![first];
    // What follows it tells where it ends.
    let mut next = console.ask("after keep", 1);
    while !next.starts_with("ok: ") {
        lines.push(next);
        next = console.read(1);
    }
    lines.join("\n")
}

/// Waits until `migrations` tells `expected` of the shop.
fn until_told(console: &mut Console, expected: &str) {
    let mut last = String::new();
    let came = console.rounds_until("keep", |console| {
        last = told(console);
        last.contains(expected)
    });
    assert!(came, "{expected}: {last}");
}

//= docs/apps.md#change-the-data-an-app-keeps
//# If the data is already in a format that the older version cannot read, the
//# shards first rewrite it with `down`, and then change the version.
#[test]
fn an_app_changes_its_data_while_it_runs_and_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--http",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let addr = addr.as_str();
    // This one does not say that its data ever changed.
    let old = unchanged(dir.path());
    let started = "ok: default's shards install it";
    drop(ask_for(
        &mut console,
        &format!("install default shop {old}"),
        1,
        started,
    ));
    let echo = "/default/shop/echo?arg=a";
    drop(http_until(
        &mut console,
        (addr, "GET", echo),
        "HTTP/1.1 200 ",
    ));
    let ann = waits_of("ann");
    let order = escaped(&Map::<u64, String>::named("orders").key(&7));
    let set = |key: &str, value: &str| {
        let path = format!("/default/shop/set-get?key={key}");
        http(addr, "POST", &path, value)
    };
    let wait = set(&ann, "3");
    assert!(wait.ends_with("\r\n\r\n3"), "{wait}");
    let nothing = set(&order, "");
    assert!(nothing.starts_with("HTTP/1.1 200 "), "{nothing}");
    assert_eq!(told(&mut console), "writes 1\nholds 1");

    // An order of nothing stops it, but no call.
    drop(ask_for(
        &mut console,
        &format!("install default shop {GUEST}"),
        1,
        started,
    ));
    until_told(&mut console, "s1 stopped at the value of `app/shop/orders");
    let shown = told(&mut console);
    assert!(shown.starts_with("writes 4\nholds 1 4\n"), "{shown}");
    assert!(shown.ends_with(": an order of nothing"), "{shown}");
    let twice = http(addr, "POST", "/default/shop/wait-twice?arg=ann", "");
    assert!(twice.ends_with("\r\n\r\n3000 6000"), "{twice}");

    // Another version goes on, though it says that it leaves the format, once
    // the order is of something.
    let tea = set(&order, "tea");
    assert!(tea.ends_with("\r\n\r\ntea"), "{tea}");
    let new = version(
        dir.path(),
        "new.wasm",
        ("an order of nothing", "an order of no tea."),
    );
    drop(ask_for(
        &mut console,
        &format!("install default shop {new} leaving 4"),
        1,
        started,
    ));
    until_told(&mut console, "writes 4\nholds 4");

    // The first reads what the change took down again.
    let first = edition_of(&old);
    drop(ask_for(
        &mut console,
        &format!("switch default shop {first}"),
        1,
        "ok: default's shards rewrite its data in format 1 first",
    ));
    until_told(&mut console, "writes 1\nholds 1");
    let add = format!("/default/shop/add?key={ann}&arg=0&arg=");
    let mut sum = String::new();
    let back = console.rounds_until("keep", |_| {
        sum = http(addr, "POST", &add, "");
        sum.ends_with("\r\n\r\n6")
    });
    assert!(back, "{sum}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_committee_changes_the_data_of_an_app_as_its_controller_says() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let apps = |rest: &[&str]| on_ledger(("apps", client_dir.path(), charter.as_str()), rest);
    let installs = |file: &str| {
        let (done, said) = apps(&["install", "shop", file]);
        assert!(done, "{said}");
    };
    let mut until = |expected: &str| {
        let mut last = String::new();
        let came = console.rounds_until("send", |_| {
            (_, last) = apps(&["migrations", "shop"]);
            last.contains(expected)
        });
        assert!(came, "{expected}: {last}");
    };
    let old = unchanged(dir.path());
    installs(&old);
    let ann = waits_of("ann");
    let order = escaped(&Map::<u64, String>::named("orders").key(&7));
    let puts = |key: &str, value: &str| {
        let target = format!("/ledger/shop/set-get?key={key}");
        let set = http(&addr, "POST", &target, value);
        assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
    };
    puts(&ann, "3");
    puts(&order, "");
    until("s40 done");

    installs(GUEST);
    until("s40 stopped at the value of `app/shop/orders");
    let twice = http(&addr, "POST", "/ledger/shop/wait-twice?arg=ann", "");
    assert!(twice.ends_with("\r\n\r\n3000 6000"), "{twice}");
    let first = edition_of(&old).to_string();
    // What it stopped at is as the first reads it, and the others go back.
    let add = format!("/ledger/shop/add?key={ann}&arg=0&arg=");
    let goes_back = |sum: &str| {
        let (done, said) = apps(&["switch", "shop", &first]);
        assert!(done, "{said}");
        let told = http(&addr, "POST", &add, "");
        assert!(told.ends_with(sum), "{told}");
    };
    goes_back("\r\n\r\n6");

    puts(&order, "tea");
    let new = version(
        dir.path(),
        "new.wasm",
        ("an order of nothing", "an order of no tea."),
    );
    let (done, said) = apps(&["install", "shop", &new, "leaving", "1"]);
    assert!(done, "{said}");
    until("s40 done");
    goes_back("\r\n\r\n6");
    assert!(console.quit().is_empty(), "nothing more");
}

/// What tells is an order of nothing, which stops the change once it begins.
#[test]
fn the_shards_of_a_bft_space_change_the_data_once_everybody_has_the_version() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, addr, [registry, file]) = registered_committee((dir.path(), afar.path()));
    let ours = |words: &[&str]| on_ledger(("apps", afar.path(), &registry), words);
    let old = unchanged(dir.path());
    assert!(ours(&["install", "shop", &old]).0);
    let order = escaped(&Map::<u64, String>::named("orders").key(&7));
    let target = format!("/ledger/shop/set-get?key={order}");
    let nothing = http(&addr, "POST", &target, "");
    assert!(nothing.starts_with("HTTP/1.1 200 "), "{nothing}");
    for key in ["a", "m"] {
        let put = on_ledger(("client", afar.path(), &registry), &["put", key, "1"]);
        assert!(put.0, "{put:?}");
    }
    split_ledger(&mut console, dir.path(), (&file, "m"));

    assert!(ours(&["try", "shop", GUEST]).0);
    let version = edition_of(GUEST).to_string();
    // By the last step the members take it on themselves.
    let plan = "25% 1h, 50% 1s";
    let (begins, some) = ours(&["rollout", "shop", "begin", &version, plan]);
    assert!(begins, "{some}");
    let mut last = String::new();
    let mut is_told = |expected: &str| {
        (_, last) = ours(&["migrations", "shop"]);
        last.contains(expected)
    };
    for _ in 0..3 {
        console.after("send");
    }
    assert!(!is_told("stopped"), "some people still have the other");
    let (goes_on, half) = ours(&["rollout", "shop", "next"]);
    assert!(goes_on, "{half}");
    let is_changing = console.rounds_until("send", |_| {
        is_told("s40 stopped at the value of `app/shop/orders")
    });
    assert!(is_changing, "{last}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_committee_changes_the_data_of_an_app_that_a_machine_puts() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, charter) = committee_of_one(dir.path(), (afar.path(), afar.path()));
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    let apps = |rest: &[&str]| {
        let (done, said) = on_ledger(("apps", afar.path(), &charter), rest);
        assert!(done, "{said}");
        said
    };
    let old = unchanged(dir.path());
    let _installed = apps(&["install", "shop", &old]);
    let ann = escaped(&Map::<String, u64>::named("waits").key(&"ann".to_owned()));
    let set = http(
        &web,
        "POST",
        &format!("/ledger/shop/set-get?key={ann}"),
        "3",
    );
    assert!(set.starts_with("HTTP/1.1 200 "), "{set}");

    let folder = tempfile::tempdir().unwrap();
    let _commit = checkout(folder.path());
    let key = folder.path().join("mine");
    let (made, mine) = once("key", &[key.to_str().unwrap(), "--publisher"]);
    assert!(made, "{mine}");
    let listed = apps(&[
        "publishers",
        "add",
        "shop",
        "bucket:pages",
        "key",
        &mine,
        "live",
    ]);
    let publisher = listed.trim().split(' ').next().unwrap();
    let node = format!("http://{web}");
    let puts = |app: &str| {
        let _script = built(folder.path(), app, "// one");
        let to = ["shop", "--space", "ledger", "--to", &node];
        let from = ["--publisher", publisher, "--key", "mine", "--from", "."];
        let mut deploy = std::process::Command::new(OLEAPH);
        let deploy = deploy.current_dir(folder.path()).arg("deploy").args(to);
        let ran = deploy.args(from).output().unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(said).unwrap())
    };
    let (put, said) = puts(GUEST);
    assert!(put, "{said}");
    let mut last = String::new();
    let came = console.rounds_until("send", |_| {
        last = apps(&["migrations", "shop"]);
        last.contains("s40 done")
    });
    assert!(came, "{last}");
    let twice = http(&web, "POST", "/ledger/shop/wait-twice?arg=ann", "");
    assert!(twice.ends_with("\r\n\r\n3000 6000"), "{twice}");
    let (undone, why) = puts(&old);
    assert!(!undone && why.contains("does not read"), "{why}");
    assert!(console.quit().is_empty(), "nothing more");
}
