//! An app whose author says how often each may ask for something of it, or
//! that an operator lets nobody ask for a while.

use super::{Console, GUEST, ask_for, committee_of_one, edition_of, http, http_to, http_until};
use super::{on_ledger, took};

#[test]
fn whoever_hammers_an_app_is_turned_away_and_nobody_else() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let web = ["--http", "127.0.0.1:0", "--proxies", "127.0.0.1"];
    let mut console = Console::start(&[ports.as_slice(), &web].concat(), dir.path());
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let install = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let echo = (addr.as_str(), "GET", "/default/shop/echo?arg=a");
    let _echoed = http_until(&mut console, echo, "HTTP/1.1 200 ");
    // It lets each address ask for this once a minute, and there is no such
    // procedure.
    let status = |address: &str, target: &str| {
        let host = format!("oleaph\r\nx-forwarded-for: 192.0.2.99, {address}");
        let answer = http_to(&addr, &host, ("GET", target), "");
        answer.split(' ').nth(1).map(str::to_owned).unwrap()
    };
    let hammered = "/default/shop/hammered";
    assert_eq!(status("192.0.2.1", hammered), "422");
    for target in [hammered, "/default/shop/Hammered/?again"] {
        assert_eq!(status("192.0.2.1", target), "429");
    }
    assert_eq!(status("192.0.2.1", echo.2), "200", "it may ask for others");
    assert_eq!(status("192.0.2.2", hammered), "422", "nobody else is");
}

#[test]
fn an_operator_pauses_what_an_app_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let web = ["--http", "127.0.0.1:0"];
    let mut console = Console::start(&[args.as_slice(), &web].concat(), dir.path());
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let addr = addr.as_str();
    let early = console.ask("pauses default shop", 1);
    assert!(early.contains("shop is not installed"), "{early}");
    let install = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let echo = (addr, "GET", "/default/shop/echo?arg=a");
    let write = (addr, "POST", "/default/shop/set-get?key=k");
    drop(http_until(&mut console, echo, "HTTP/1.1 200 "));
    let none = "ok: shop is not paused";
    assert_eq!(console.ask("pauses default shop", 1).trim(), none);

    let pause = "pause default shop POST /set-get for 1h";
    drop(ask_for(&mut console, pause, 1, "ok"));
    let refused = http_until(&mut console, write, "HTTP/1.1 503 ");
    assert!(refused.contains("the app is paused for this"), "{refused}");
    let wait = refused
        .to_ascii_lowercase()
        .split("retry-after: ")
        .nth(1)
        .and_then(|rest| rest.lines().next()?.parse::<u32>().ok());
    let soon = wait.is_some_and(|wait| (3_000..=3_600).contains(&wait));
    assert!(soon, "{refused}");
    let read = http(addr, "GET", write.2, "");
    assert!(read.starts_with("HTTP/1.1 200 "), "it still reads: {read}");
    let apps = console.ask("apps", 1);
    assert!(apps.trim().ends_with(" paused"), "{apps}");
    let listed = console.ask("pauses default shop", 1);
    assert!(listed.starts_with("POST /set-get until 20"), "{listed}");

    drop(ask_for(&mut console, "unpause default shop", 1, "ok"));
    drop(http_until(&mut console, write, "HTTP/1.1 200 "));
    assert_eq!(console.ask("pauses default shop", 1).trim(), none);
    let version = edition_of(GUEST).to_string();
    let history = console.ask("history default shop", 3);
    let done: Vec<_> = history
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    let [(_, ended), (_, paused), (_, live)] = done.as_slice() else {
        panic!("{history}");
    };
    assert_eq!(*ended, format!("unpaused {version} operator"));
    assert!(
        paused.starts_with("paused POST /set-get until 20"),
        "{paused}"
    );
    assert_eq!(*live, format!("live {version} operator"));
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_controller_pauses_an_app_that_a_committee_keeps() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "shop", GUEST]);
    assert_eq!(installed, took("shop", GUEST));
    let echo = (addr.as_str(), "GET", "/ledger/shop/echo?arg=a");
    drop(http_until(&mut console, echo, "HTTP/1.1 200 "));

    let (paused, why) = on_ledger(ours, &["pause", "shop", "/echo", "for", "1h"]);
    assert!(paused, "{why}");
    let refused = http(addr.as_str(), "GET", echo.2, "");
    assert!(refused.starts_with("HTTP/1.1 503 "), "at once: {refused}");
    let (_, listed) = on_ledger(ours, &["pauses", "shop"]);
    assert!(listed.starts_with("/echo until 20"), "{listed}");
    let (ended, told) = on_ledger(ours, &["unpause", "shop", "/echo"]);
    assert!(ended, "{told}");
    drop(http_until(&mut console, echo, "HTTP/1.1 200 "));
    let none = (true, "ok: shop is not paused".to_owned());
    assert_eq!(on_ledger(ours, &["pauses", "shop"]), none);
    let (_, history) = on_ledger(ours, &["history", "shop"]);
    let newest = history.lines().take(2);
    let changes: Vec<_> = newest.filter_map(|line| line.split(' ').nth(1)).collect();
    assert_eq!(changes, ["unpaused", "paused"], "{history}");
    assert!(console.quit().is_empty(), "nothing more");
}
