//! Apps a namespace installs, called over HTTP from inside a node.

use std::io::{Read as _, Write as _};
use std::time::{Duration, Instant};

use super::{ANSWER_TIMEOUT, Console, ask_until};

/// The test guest of `oleaph-wasm`: `echo` replies its arguments, and
/// `set-get` sets the key its prefix names and reads it back.
const GUEST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../procedures/wasm/tests/guest.wasm"
);

/// Sends `method` to `target` at `addr`, with `body`: the whole response.
fn http(addr: &str, method: &str, target: &str, body: &str) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// Sends what [`http`] does until the response starts with `status`,
/// for at most 20 seconds: the response.
fn http_until(addr: &str, method: &str, target: &str, status: &str) -> String {
    let started = Instant::now();
    loop {
        let response = http(addr, method, target, "");
        if response.starts_with(status) {
            return response;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{target}: {response}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn an_app_the_operator_installs_answers_http_requests() {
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
    drop(ask_until(
        &mut console,
        &format!("install default shop {GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    // The shard installs it once its leader next looks.
    let echoed = http_until(
        addr,
        "GET",
        "/default/shop/echo?arg=a&arg=b",
        "HTTP/1.1 200 ",
    );
    assert!(echoed.ends_with("\r\n\r\nab"), "{echoed}");
    let set = http(addr, "POST", "/default/shop/set-get?key=k", "v");
    assert!(
        set.starts_with("HTTP/1.1 200 ") && set.ends_with("\r\n\r\nv"),
        "{set}"
    );
    let query = http(addr, "GET", "/default/shop/set-get?key=k&arg=w", "");
    assert!(query.starts_with("HTTP/1.1 200 "), "a query reads: {query}");
    assert!(!query.ends_with("\r\n\r\nw"), "but writes nothing: {query}");
    let missing = http(addr, "GET", "/default/cart/echo", "");
    assert!(missing.starts_with("HTTP/1.1 404 "), "{missing}");
    let apps = console.ask("apps", 1);
    assert!(
        apps.starts_with("default anyone writes 100000000 fuel shop "),
        "{apps}"
    );
    // Only apps write the default namespace's shards, but not the meta
    // shard, which holds the default namespace's first keys: once the
    // shards had a round to switch, the meta shard still takes writes.
    drop(ask_until(&mut console, "writers default apps", 1, "ok"));
    let guarding = console.ask("apps", 1);
    assert!(
        guarding.starts_with("default apps writes 100000000 fuel shop "),
        "{guarding}"
    );
    std::thread::sleep(Duration::from_secs(6));
    let guarded = http(addr, "POST", "/default/shop/set-get?key=k", "x");
    assert!(
        guarded.ends_with("\r\n\r\nx"),
        "apps still write: {guarded}"
    );
    // A namespace that gives each call little fuel fails the calls that
    // burn more, on every shard once it switched, until it gives more.
    drop(ask_until(&mut console, "fuel default 100", 1, "ok"));
    let starving = console.ask("apps", 1);
    assert!(
        starving.starts_with("default apps writes 100 fuel shop "),
        "{starving}"
    );
    let starved = http_until(addr, "GET", "/default/shop/echo?arg=a", "HTTP/1.1 422 ");
    assert!(starved.contains("ran out of fuel"), "{starved}");
    drop(ask_until(&mut console, "fuel default 100000000", 1, "ok"));
    drop(http_until(
        addr,
        "GET",
        "/default/shop/echo?arg=a",
        "HTTP/1.1 200 ",
    ));
    drop(ask_until(&mut console, "uninstall default shop", 1, "ok"));
    drop(ask_until(&mut console, "writers default anyone", 1, "ok"));
    drop(http_until(
        addr,
        "GET",
        "/default/shop/echo",
        "HTTP/1.1 404 ",
    ));
    assert!(console.quit().is_empty(), "nothing more");
}
