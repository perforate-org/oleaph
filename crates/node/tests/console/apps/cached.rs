//! What an app comes to by its caches, on a node that keeps it.

use super::{Console, GUEST, ask_for, http, http_until};

//= docs/app-data.md#cache
//# it is never older than what the function would return now
#[test]
fn what_an_app_keeps_goes_with_the_write_that_changes_it() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let web = ["--http", "127.0.0.1:0"];
    let mut console = Console::start(&[ports.as_slice(), &web].concat(), dir.path());
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let install = format!("install default shop {GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let left = "/default/shop/left-kept?arg=ann";
    let first = http_until(&mut console, (&addr, "GET", left), "HTTP/1.1 200 ");
    assert!(first.ends_with("\r\n\r\n0 0"), "{first}");
    for given in 1..=3 {
        let before = given - 1;
        let wrote = http(&addr, "POST", left, "-1");
        assert!(
            wrote.ends_with(&format!("\r\n\r\n{before} {given}")),
            "{wrote}"
        );
        for _ in 0..2 {
            let kept = http(&addr, "GET", left, "");
            assert!(
                kept.ends_with(&format!("\r\n\r\n{given} {given}")),
                "{kept}"
            );
        }
    }
    let late = http(&addr, "GET", "/default/shop/late", "");
    assert!(late.starts_with("HTTP/1.1 422 "), "{late}");
    assert!(late.contains("cannot depend on"), "{late}");
}
