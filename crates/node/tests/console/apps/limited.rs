//! An app whose author says how often each may ask for something of it.

use super::{Console, GUEST, ask_for, http_to, http_until};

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
