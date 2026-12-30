//! What an app logged, as those who look after it read it.

use super::{WEB_GUEST, committee_of_one, controlled_from, http, http_until, on_ledger};
use crate::{ask_for, key_of, once};

//= docs/apps.md#read-its-logs
//# `oleaph logs` asks every node, as a controller of the space
//= docs/apps.md#read-its-logs
//# `--request <number>` shows what was logged for it.
#[test]
fn a_controller_reads_what_an_app_logged_for_a_request() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let client_key = key_of(afar.path());
    let afar = afar.path().to_str().unwrap();
    let joins = ["site", "--dir", afar, "--peer", &peer];
    let looks = |options: &[&str]| once("logs", &[joins.as_slice(), options].concat());
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let none = console.ask("logs default site", 1);
    assert_eq!(none, "ok: site logged nothing like that");
    let hello = (web.as_str(), "GET", "/default/site/");
    drop(http_until(&mut console, hello, "HTTP/1.1 200 "));
    let numbered = |target: &str| {
        let failed = http(&web, "GET", target, "");
        assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
        let told = failed
            .lines()
            .find_map(|line| line.strip_prefix("oleaph-request: "));
        told.unwrap_or_else(|| panic!("a number: {failed}"))
            .to_owned()
    };
    let first = numbered("/default/site/panic?of=it");
    let second = numbered("/default/site/panic");
    assert_ne!(first, second, "each has its own");

    let (served, barred) = looks(&[]);
    assert!(!served, "no controller yet: {barred}");
    assert!(barred.contains("no controller of default"), "{barred}");
    let unasked = || once("statements", &joins[1..]);
    let (is_told, why) = unasked();
    assert!(!is_told, "nor of what it was asked: {why}");
    assert!(why.contains("no controller of default"), "{why}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &format!("ok: sp0 cft's controllers are {client_key}"),
    ));
    let (looked, shown) = looks(&["--since", "1h"]);
    assert!(looked, "{shown}");
    let at = |number: &str| shown.find(&format!(" request {number} shard 1 "));
    assert!(at(&first).is_some() && at(&first) < at(&second), "{shown}");
    assert!(shown.contains(" http /panic failed "), "{shown}");
    assert!(!shown.contains("of=it"), "a query is not kept: {shown}");
    assert!(shown.contains("\n    error  thread "), "{shown}");
    assert!(shown.contains("ms on n1\n"), "{shown}");

    let (_, one) = looks(&["--request", &second]);
    assert!(one.contains(&second) && !one.contains(&first), "{one}");
    let (_, last) = looks(&["--last", "1"]);
    assert!(last.contains(&second) && !last.contains(&first), "{last}");
    let nothing = "ok: the space was asked nothing like that";
    assert_eq!(unasked(), (true, nothing.to_owned()));
    let none_like_it = looks(&["--text", "nothing like it"]);
    assert_eq!(none_like_it, (true, String::new()));
    let none_since = looks(&["--since", "0s"]);
    assert_eq!(none_since, (true, String::new()));

    // Its operator reads the same at the console, and the number of a failure.
    let lines = one.lines().count();
    let told = console.ask(&format!("logs default site --request {second}"), lines);
    assert_eq!(told.trim_end(), one.trim_end());
    let failures = console.ask("errors default site", 5);
    assert!(
        failures.contains(&format!(" ago, request {second}")),
        "{failures}"
    );
}

//= docs/apps.md#read-its-logs
//# `oleaph logs` asks every node, as a controller of the space
#[test]
fn an_operator_reads_what_happened_to_the_node() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, _, peer) = controlled_from(dir.path(), afar.path());
    let starts = console.ask("logs @node --text starts --last 1", 1);
    assert!(starts.contains(" node info  oleaph "), "{starts}");
    assert!(starts.contains(" --found"), "{starts}");
    let refused = console.ask("logs default @node", 1);
    assert!(refused.starts_with("commands:"), "of no space: {refused}");
    // One who controls a space has no say over its nodes.
    let client_key = key_of(afar.path());
    let expected = format!("ok: sp0 cft's controllers are {client_key}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &expected,
    ));
    let afar = afar.path().to_str().unwrap();
    let (is_told, why) = once("logs", &["@node", "--dir", afar, "--peer", &peer]);
    assert!(!is_told, "{why}");
}

#[test]
fn only_a_controller_of_a_bft_space_reads_what_its_apps_logged() {
    let (dir, ours) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let stranger = tempfile::tempdir().unwrap();
    let keys = (ours.path(), stranger.path());
    let (console, web, charter) = committee_of_one(dir.path(), keys);
    let joins = ("apps", ours.path(), charter.as_str());
    let (installed, told) = on_ledger(joins, &["install", "web", WEB_GUEST]);
    assert!(installed, "{told}");
    let failed = http(&web, "GET", "/ledger/web/panic", "");
    assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
    let looks = |who: &std::path::Path| {
        let who = who.to_str().unwrap();
        let given = ["--dir", who, "--charter", &charter, "--space", "ledger"];
        once("logs", &[["web"].as_slice(), &given].concat())
    };
    let (looked, shown) = looks(ours.path());
    assert!(looked && shown.contains(" http /panic failed "), "{shown}");
    let (heard, barred) = looks(stranger.path());
    assert!(!heard, "{barred}");
    assert!(barred.contains("no controller of ledger"), "{barred}");
    assert!(console.quit().is_empty(), "nothing more");
}
