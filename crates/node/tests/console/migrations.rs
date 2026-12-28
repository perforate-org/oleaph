//! An app whose data changes its format while it runs.

use std::fmt::Write as _;

use oleaph_data::Map;

use super::apps::{GUEST, edition_of, http, http_until};
use super::{Console, ask_for};

/// The guest with its `from`, wherever that is, as `to`, of the same length: a
/// version of it that differs in this alone.
fn version(dir: &std::path::Path, name: &str, (from, to): (&str, &str)) -> String {
    assert_eq!(from.len(), to.len());
    let mut body = std::fs::read(GUEST).unwrap();
    let mut changed = 0;
    for at in 0..=body.len() - from.len() {
        if body[at..].starts_with(from.as_bytes()) {
            body[at..at + from.len()].copy_from_slice(to.as_bytes());
            changed += 1;
        }
    }
    assert!(changed > 0, "{from}");
    let file = dir.join(name);
    std::fs::write(&file, body).unwrap();
    file.to_str().unwrap().to_owned()
}

/// `key` as a part of a URL.
fn escaped(key: &[u8]) -> String {
    key.iter().fold(String::new(), |mut escaped, byte| {
        write!(escaped, "%{byte:02X}").unwrap();
        escaped
    })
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
    let old = version(
        dir.path(),
        "old.wasm",
        ("oleaph:migrations", "oleaph:unspecific"),
    );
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
    let ann = escaped(&Map::<String, u64>::named("waits").key(&"ann".to_owned()));
    let order = escaped(&Map::<u64, String>::named("orders").key(&7));
    let set = http(
        addr,
        "POST",
        &format!("/default/shop/set-get?key={ann}"),
        "3",
    );
    assert!(set.ends_with("\r\n\r\n3"), "{set}");
    let set = http(
        addr,
        "POST",
        &format!("/default/shop/set-get?key={order}"),
        "",
    );
    assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
    assert_eq!(told(&mut console), "writes 1\nholds 1");

    // An order of nothing stops it, but no call.
    drop(ask_for(
        &mut console,
        &format!("install default shop {GUEST}"),
        1,
        started,
    ));
    until_told(&mut console, "s0 stopped at the value of `app/shop/orders");
    let shown = told(&mut console);
    assert!(shown.starts_with("writes 4\nholds 1 2 3 4\n"), "{shown}");
    assert!(shown.ends_with(": an order of nothing"), "{shown}");
    let twice = http(addr, "POST", "/default/shop/wait-twice?arg=ann", "");
    assert!(twice.ends_with("\r\n\r\n3000 6000"), "{twice}");

    // Another version goes on, once the order is of something.
    let set = http(
        addr,
        "POST",
        &format!("/default/shop/set-get?key={order}"),
        "tea",
    );
    assert!(set.ends_with("\r\n\r\ntea"), "{set}");
    let new = version(
        dir.path(),
        "new.wasm",
        ("an order of nothing", "an order of no-thing"),
    );
    drop(ask_for(
        &mut console,
        &format!("install default shop {new}"),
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
