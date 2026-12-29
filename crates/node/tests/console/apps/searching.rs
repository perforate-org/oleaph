//! An app that searches what each of its users keeps.

use super::{WEB_GUEST, http, http_until};
use crate::{Console, ask_for};

/// Searches the notes of `whose` for `query` over HTTP.
fn find(addr: &str, whose: u64, query: &str) -> String {
    let target = format!("/default/web/find/{whose}/{query}");
    let response = http(addr, "GET", &target, "");
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap();
    format!("{status} {body}")
}

#[test]
fn an_app_searches_what_one_of_its_users_keeps_and_tells_nothing_of_the_others() {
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
    drop(ask_for(
        &mut console,
        &format!("install default web {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let kept = "HTTP/1.1 200 ";
    drop(http_until(
        &mut console,
        (addr, "GET", "/default/web/"),
        kept,
    ));
    let write = |at: &str, text: &str| {
        let written = http(addr, "POST", &format!("/default/web/notes/{at}"), text);
        assert!(written.starts_with(kept), "{written}");
    };
    write("1/1", "how to brew green tea");
    write("1/2", "green paint for the garden fence");
    assert_eq!(
        find(addr, 1, "tea"),
        "409 refused: there is no index to search",
        "the operator did not ask for one"
    );
    drop(ask_for(&mut console, "searchable default text", 1, "ok"));
    let indexed = |node: &mut Console, whose: u64, last: &str| {
        let mut found = String::new();
        let round = node.rounds_until("keep index", |_| {
            found = find(addr, whose, "green%20tea");
            found.starts_with("200 ") && found.contains(last)
        });
        assert!(round, "{whose}: {found}");
        found
    };
    let alone = indexed(&mut console, 1, "fence");
    assert!(alone.starts_with("200 1 #0 "), "the best is first: {alone}");
    // Another's notes would make `tea` common, and `green` rare.
    for note in 0..20 {
        write(&format!("2/{note}"), "tea after tea after tea");
    }
    write("2/20", "nothing but coffee and green tea");
    drop(indexed(&mut console, 2, "coffee"));
    assert_eq!(find(addr, 1, "green%20tea"), alone, "as before");
    assert_eq!(find(addr, 1, "coffee"), "200 ", "another keeps it");
    let post = http(addr, "POST", "/default/web/find/1/tea", "");
    assert!(
        post.ends_with("only a call that only reads may search"),
        "{post}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}
