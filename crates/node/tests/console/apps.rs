//! Apps a space installs, called over HTTP from inside a node.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};

use oleaph_logs::{Limits, Logs, Owner, Query, Trigger};
use oleaph_storage::{Digest, Edition, Level, SpaceId};

#[path = "apps/disuse.rs"]
mod disuse;

use super::{
    ANSWER_TIMEOUT, Console, alone, ask_for, enrol, enter, http_get, key_of, once, principal_of,
    split_ledger,
};

#[path = "apps/deploying.rs"]
mod deploying;
#[path = "apps/logs.rs"]
mod logs;
#[path = "apps/migrations.rs"]
mod migrations;
#[path = "apps/rollout.rs"]
mod rollout;

pub(super) use self::deploying::{answers, built};
pub(super) use self::migrations::unchanged;

/// The test guest of `oleaph-wasm`: `echo` replies its arguments, and
/// `set-get` sets the key its prefix names and reads it back.
pub(super) const GUEST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../procedures/wasm/tests/guest.wasm"
);

/// The test handler of `oleaph-wasm`, written with axum: `/` says hello,
/// and `/count` reads or adds to a count.
pub(super) const WEB_GUEST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../procedures/wasm/tests/web-guest.wasm"
);

/// Sends `method` to `target` at `addr`, with `body`: the whole response.
pub(super) fn http(addr: &str, method: &str, target: &str, body: &str) -> String {
    http_to(addr, "oleaph", (method, target), body)
}

/// Sends `method` to `target` at `addr`, for `host`, with `body`: the
/// whole response.
pub(super) fn http_to(
    addr: &str,
    host: &str,
    (method, target): (&str, &str),
    body: &str,
) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// Sends what [`http`] does until the response starts with `status`,
/// for at most [`LONG`](super::LONG), through rounds of the node's `keep`,
/// which installs what the meta shard records: the response.
pub(super) fn http_until(
    console: &mut Console,
    (addr, method, target): (&str, &str, &str),
    status: &str,
) -> String {
    let mut response = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            response = http(addr, method, target, "");
            response.starts_with(status)
        }),
        "{target}: {response}"
    );
    response
}

/// A question asked over HTTP goes to the procedure of the shop whose
/// card answers it, which needs the player the question did not name in
/// a form the router reads.
fn a_question_goes_to_the_procedure_that_answers_it(addr: &str) {
    let asked = http(
        addr,
        "POST",
        "/default/_ask",
        "how much stamina does a player have left?",
    );
    assert!(asked.starts_with("HTTP/1.1 200 "), "{asked}");
    assert!(
        asked.ends_with(
            r#"{"answer":"needs_input","app":"shop","missing":["player"],"procedure":"left"}"#
        ),
        "{asked}"
    );
    // A question that names the player is answered by the procedure.
    let named = http(
        addr,
        "POST",
        "/default/_ask",
        "how much stamina does Alice have left?",
    );
    assert!(
        named.ends_with(
            r#"{"answer":"called","app":"shop","args":["Alice"],"ended":"replied","procedure":"left","reply":"0"}"#
        ),
        "{named}"
    );
}

/// An AI that was asked for an argument lists the procedures through
/// `oleaph mcp`, and calls the one it was pointed to with the argument.
pub(super) fn an_ai_calls_a_procedure_over_mcp(console: &mut Console, dir: &str, peer: &str) {
    drop(ask_for(
        console,
        &format!("install default shop {GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let joining = ["--dir", dir, "--peer", peer];
    let request = |id: u32, tool: &str, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments},"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}}}}}}}}"#
        )
    };
    let mut listed = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            listed = super::mcp(&joining, &[request(1, "procedures", "{}")]);
            listed.contains(r#""procedure":"left""#)
        }),
        "never listed: {listed}"
    );
    assert!(
        !listed.contains(r#""procedure":"stamina""#),
        "one that writes is not listed: {listed}"
    );
    let called = super::mcp(
        &joining,
        &[request(
            2,
            "call",
            r#"{"app":"shop","procedure":"left","arguments":{"player":"alice"}}"#,
        )],
    );
    assert!(called.contains(r#""answer":"called""#), "{called}");
    assert!(called.contains(r#""reply":"0""#), "{called}");
}

/// The shard's leader reports what the app spent there on its next beat:
/// the fuel its calls burned, and the bytes its keys hold.
fn the_leader_reports_what_the_app_spent(console: &mut Console) {
    let mut spent = String::new();
    assert!(
        console.rounds_until("beat", |console| {
            spent = console.ask("apps", 1);
            spent.contains(" burned ")
                && !spent.contains(" burned 0 ")
                && !spent.contains(" stores 0")
        }),
        "spending: {spent}"
    );
}

/// The operator lets the app store a byte: the meta shard judges it full
/// once its shard's leader reports, and its shard refuses its writes once
/// it installs that, until the operator lifts the limit.
fn an_app_that_stores_too_much_writes_no_more(console: &mut Console, addr: &str) {
    drop(ask_for(
        console,
        "limit default shop stores 1 burns none",
        1,
        "ok",
    ));
    let mut curbed = String::new();
    assert!(
        console.rounds_until("beat", |console| {
            curbed = console.ask("apps", 1);
            curbed.contains(" limits stores 1 burns none curbed full")
        }),
        "curbed: {curbed}"
    );
    let full = http_until(
        console,
        (addr, "POST", "/default/shop/set-get?key=k"),
        "HTTP/1.1 507 ",
    );
    assert!(full.contains("stores more"), "{full}");
    let echoed = http(addr, "GET", "/default/shop/echo?arg=a", "");
    assert!(
        echoed.starts_with("HTTP/1.1 200 "),
        "reads still run: {echoed}"
    );
    drop(ask_for(console, "limit default shop none", 1, "ok"));
    drop(http_until(
        console,
        (addr, "POST", "/default/shop/set-get?key=k"),
        "HTTP/1.1 200 ",
    ));
}

/// A call runs within the fuel and the memory its space gives it.
fn an_app_runs_within_what_its_space_gives(console: &mut Console, addr: &str) {
    // A space that gives each read little fuel fails the reads that
    // burn more, on every shard once it switched, until it gives more.
    drop(ask_for(console, "read-fuel default 100", 1, "ok"));
    let starving = console.ask("apps", 1);
    assert!(
        starving.starts_with(
            "default apps writes 1000000000 fuel 100 read-fuel 128MiB memory 2MiB 4MiB http calls none searches none shop "
        ),
        "{starving}"
    );
    let starved = http_until(
        console,
        (addr, "GET", "/default/shop/echo?arg=a"),
        "HTTP/1.1 422 ",
    );
    assert!(starved.contains("ran out of fuel"), "{starved}");
    drop(ask_for(console, "read-fuel default 5000000000", 1, "ok"));
    // And one that gives each call little memory fails the calls that ask
    // for more.
    drop(ask_for(console, "memory default 32MiB", 1, "ok"));
    console.after("keep");
    console.after("keep");
    let cramped = console.ask("apps", 1);
    assert!(
        cramped
            .starts_with("default apps writes 1000000000 fuel 5000000000 read-fuel 32MiB memory 2MiB 4MiB http calls "),
        "{cramped}"
    );
    let grown = http(addr, "GET", "/default/shop/grow", "");
    assert!(grown.contains("the procedure trapped"), "{grown}");
    drop(ask_for(console, "memory default 128MiB", 1, "ok"));
    // One that takes bodies of other sizes says so.
    drop(ask_for(console, "http default 1MiB 3MiB", 1, "ok"));
    let sized = console.ask("apps", 1);
    assert!(sized.contains(" 1MiB 3MiB http calls "), "{sized}");
    drop(ask_for(console, "http default 2MiB 4MiB", 1, "ok"));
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
            "--http-search",
            "default",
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
        &format!("install default shop {GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    // The shard installs it once its leader next looks.
    let echoed = http_until(
        &mut console,
        (addr, "GET", "/default/shop/echo?arg=a&arg=b"),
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
    a_question_goes_to_the_procedure_that_answers_it(addr);
    let apps = console.ask("apps", 1);
    assert!(
        apps.starts_with(
            "default anyone writes 1000000000 fuel 5000000000 read-fuel 128MiB memory 2MiB 4MiB http calls none searches none shop "
        ),
        "{apps}"
    );
    the_leader_reports_what_the_app_spent(&mut console);
    an_app_that_stores_too_much_writes_no_more(&mut console, addr);
    // The operator has the space indexed for search, and then not.
    drop(ask_for(&mut console, "searchable default text", 1, "ok"));
    let indexed = console.ask("apps", 1);
    assert!(
        indexed.starts_with(
            "default anyone writes 1000000000 fuel 5000000000 read-fuel 128MiB memory 2MiB 4MiB http calls none searches text shop "
        ),
        "{indexed}"
    );
    drop(ask_for(&mut console, "searchable default none", 1, "ok"));
    // Only apps write the default space's shards, but not the meta
    // shard, which holds the default space's first keys: once the
    // shards had a round to switch, the meta shard still takes writes.
    drop(ask_for(&mut console, "writers default apps", 1, "ok"));
    let guarding = console.ask("apps", 1);
    assert!(
        guarding.starts_with(
            "default apps writes 1000000000 fuel 5000000000 read-fuel 128MiB memory 2MiB 4MiB http calls none searches none shop "
        ),
        "{guarding}"
    );
    console.after("keep");
    let guarded = http(addr, "POST", "/default/shop/set-get?key=k", "x");
    assert!(
        guarded.ends_with("\r\n\r\nx"),
        "apps still write: {guarded}"
    );
    an_app_runs_within_what_its_space_gives(&mut console, addr);
    drop(http_until(
        &mut console,
        (addr, "GET", "/default/shop/echo?arg=a"),
        "HTTP/1.1 200 ",
    ));
    drop(ask_for(&mut console, "uninstall default shop", 1, "ok"));
    drop(ask_for(&mut console, "writers default anyone", 1, "ok"));
    drop(http_until(
        &mut console,
        (addr, "GET", "/default/shop/echo"),
        "HTTP/1.1 404 ",
    ));
    assert!(console.quit().is_empty(), "nothing more");
}

/// What a client joins the one node of a cluster by, whose key is `node_key`.
pub(super) fn peer_of(console: &mut Console, node_key: &str) -> String {
    let members = console.ask("members", 4);
    let addr = members
        .lines()
        .nth(1)
        .and_then(|voter| voter.split_whitespace().nth(2))
        .unwrap_or_else(|| panic!("an address: {members}"));
    format!("1={addr},{node_key}")
}

/// A node that founds a cluster in `dir` which the key of `afar` may join,
/// and whose space no key controls yet: its console, where it answers
/// HTTP, and what a client joins it by.
pub(super) fn controlled_from(
    dir: &std::path::Path,
    afar: &std::path::Path,
) -> (Console, String, String) {
    controlled_with(&[], dir, afar)
}

/// The same, with `options` besides.
pub(super) fn controlled_with(
    options: &[&str],
    dir: &std::path::Path,
    afar: &std::path::Path,
) -> (Console, String, String) {
    let (node_key, client_key) = (key_of(dir), key_of(afar));
    let args = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--http",
        "127.0.0.1:0",
    ];
    let args = [
        args.as_slice(),
        &["--client", &client_key, "--found"],
        options,
    ]
    .concat();
    let mut console = Console::start(&args, dir);
    let calling = console.read(1);
    let web = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"));
    // The meta shard elects its leader a moment after the node starts.
    drop(ask_for(
        &mut console,
        "controllers default",
        1,
        "ok: sp0 cft's controllers are none",
    ));
    let peer = peer_of(&mut console, &node_key);
    (console, web.to_owned(), peer)
}

//= docs/apps.md#install-an-app
//# Clients whose keys the console's `controllers <name> <key>…` lists can do
//# the same from elsewhere, with `oleaph apps`.
#[test]
fn a_controller_installs_the_apps_of_a_cft_space_from_afar() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let web = web.as_str();
    let client_key = key_of(afar.path());
    let afar = afar.path().to_str().unwrap();
    let installs = |change: &[&str]| {
        once(
            "apps",
            &[["--dir", afar, "--peer", &peer].as_slice(), change].concat(),
        )
    };
    let install = ["install", "shop", GUEST];
    let (early, stranger) = installs(&install);
    assert!(!early, "no controller yet: {stranger}");
    assert!(stranger.contains("no controller of default"), "{stranger}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &format!("ok: sp0 cft's controllers are {client_key}"),
    ));
    let (installed, shown) = installs(&install);
    assert!(installed, "{shown}");
    assert!(
        shown.starts_with("ok: default's shards install it"),
        "{shown}"
    );
    let echoed = http_until(
        &mut console,
        (web, "GET", "/default/shop/echo?arg=a"),
        "HTTP/1.1 200 ",
    );
    assert!(echoed.ends_with("\r\n\r\na"), "{echoed}");
    let (told, reserved) = installs(&["fuel", "1"]);
    assert!(!told, "the operator's to say: {reserved}");
    assert!(
        reserved.contains("only default's operator says that"),
        "{reserved}"
    );
    let (recounted, history) = installs(&["history", "shop"]);
    assert!(recounted, "{history}");
    let (at, what) = history.trim().split_once(' ').unwrap();
    assert!(at.starts_with("20") && at.ends_with('Z'), "{at}");
    let done = format!("live {} controller ", edition_of(GUEST));
    assert!(what.starts_with(&done), "{what}");
    assert_eq!(
        console.ask("history default shop", 1).trim(),
        history.trim()
    );
    assert_eq!(
        console.ask("history default lost", 1).trim(),
        "ok: lost has no history"
    );
    let (asked, formats) = installs(&["migrations", "shop"]);
    assert!(asked && formats.starts_with("writes "), "{formats}");
    let publisher =
        "shop github https://token.actions.githubusercontent.com 12 3 deploy.yml live branch:main";
    let enrols = [
        &["publishers", "add"],
        &*publisher.split(' ').collect::<Vec<_>>(),
    ]
    .concat();
    let (added, listed) = installs(&enrols);
    assert!(added, "{listed}");
    let number = listed
        .strip_suffix(publisher)
        .map(str::trim)
        .unwrap_or_default();
    assert_eq!(number.len(), 32, "{listed}");
    assert_eq!(
        console.ask("publishers default", 1).trim(),
        format!("{number} {publisher}")
    );
    a_job_puts_nothing_without_a_token(web, number);
    let removal = format!("publishers default remove {number}");
    let none = "ok: default has no publishers";
    assert_eq!(console.ask(&removal, 1).trim(), none);
    drop(ask_for(&mut console, "controllers default none", 1, "ok"));
    let (read, uncontrolled) = installs(&["publishers"]);
    assert!(!read, "a controller's to read: {uncontrolled}");
    let (retold, unknown) = installs(&["history", "shop"]);
    assert!(!retold, "and this too: {unknown}");
    assert!(unknown.contains("no controller of default"), "{unknown}");
    let (removed, past) = installs(&["uninstall", "shop"]);
    assert!(!removed, "a controller no more: {past}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// The publisher `number` of the shop may ask the node over HTTP, which
/// believes only who brings a token.
fn a_job_puts_nothing_without_a_token(web: &str, number: &str) {
    let path = format!("/_publish/default/{number}");
    let told = http(web, "GET", &path, "");
    assert!(told.starts_with("HTTP/1.1 200 "), "{told}");
    // The shop was installed once.
    assert!(
        told.ends_with(r#"{"app":"shop","bucket":null,"turn":1}"#),
        "{told}"
    );
    let zeros = "0".repeat(64);
    let wish = format!("{path}?right=live&turn=1&body={zeros}&files={zeros}");
    let refused = http(web, "POST", &wish, "");
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    let other = http(web, "GET", &format!("{path}0"), "");
    assert!(other.starts_with("HTTP/1.1 404 "), "{other}");
}

/// A server on this machine that answers one request with `price`, and
/// hands back the request it read.
fn price_server() -> (u16, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut asked = Vec::new();
        let mut buffer = [0; 1024];
        while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).unwrap();
            asked.extend_from_slice(buffer.get(..read).unwrap());
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nprice")
            .unwrap();
        String::from_utf8(asked).unwrap()
    });
    (port, serving)
}

#[test]
fn an_app_calls_out_where_its_space_lets_it_and_takes_the_answer() {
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
    let (port, serving) = price_server();
    drop(ask_for(
        &mut console,
        &format!("install default shop {GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    drop(ask_for(
        &mut console,
        &format!("outcalls default 127.0.0.1:{port}"),
        1,
        "ok",
    ));
    // The shard learns where it may call in a round of `keep` that
    // begins after the meta shard recorded it: the round under way may
    // have read the record before. A call that asks earlier is refused
    // for good.
    console.after("keep");
    console.after("keep");
    let apps = console.ask("apps", 1);
    assert!(
        apps.starts_with(&format!(
            "default anyone writes 1000000000 fuel 5000000000 read-fuel 128MiB memory 2MiB 4MiB http calls 127.0.0.1:{port} searches none shop "
        )),
        "{apps}"
    );
    // Once the shard installed the app and learned where it may call, the
    // call asks; the leader sends, and the answer goes to `fetched`,
    // which writes it under the call's prefix.
    let target = format!("/default/shop/fetch?key=k&arg=http://127.0.0.1:{port}/price");
    let asked = http_until(&mut console, (addr, "POST", &target), "HTTP/1.1 200 ");
    assert!(asked.ends_with("\r\n\r\nasked"), "{asked}");
    // A request in flight may take the sender's whole patience, of ten
    // seconds.
    let mut taken = String::new();
    assert!(
        console.rounds_until("send", |_| {
            taken = http(addr, "POST", "/default/shop/take?key=k", "");
            taken.ends_with("\r\n\r\nctx 200 price")
        }),
        "{taken}"
    );
    let request = serving.join().unwrap().to_ascii_lowercase();
    assert!(request.starts_with("get /price http/1.1\r\n"), "{request}");
    assert!(request.contains("idempotency-key: "), "{request}");
    assert!(request.contains("accept: text/plain\r\n"), "{request}");
    drop(ask_for(&mut console, "outcalls default none", 1, "ok"));
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn an_app_sends_a_message_to_another_and_takes_its_reply() {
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
    for app in ["cart", "shop"] {
        drop(ask_for(
            &mut console,
            &format!("install default {app} {GUEST}"),
            1,
            "ok: default's shards install it",
        ));
    }
    // Both apps are installed once each answers.
    for app in ["cart", "shop"] {
        let echoed = http_until(
            &mut console,
            (addr, "GET", &format!("/default/{app}/echo?arg=up")),
            "HTTP/1.1 200 ",
        );
        assert!(echoed.ends_with("\r\n\r\nup"), "{echoed}");
    }
    // The shop sends the cart's `echo` a message; the leader delivers it,
    // and the reply goes to the shop's `told`, which writes it under the
    // call's prefix.
    let target = "/default/shop/tell?key=k&arg=cart&arg=echo&arg=hi";
    let sent = http(addr, "POST", target, "");
    assert!(sent.ends_with("\r\n\r\nsent"), "{sent}");
    let mut taken = String::new();
    assert!(
        console.rounds_until("send", |_| {
            taken = http(addr, "POST", "/default/shop/take?key=k", "");
            taken.ends_with("\r\n\r\nctx ok hi")
        }),
        "{taken}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn an_app_sets_a_timer_and_its_handler_runs_once_it_is_due() {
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
        &format!("install default shop {GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let echoed = http_until(
        &mut console,
        (addr, "GET", "/default/shop/echo?arg=up"),
        "HTTP/1.1 200 ",
    );
    assert!(echoed.ends_with("\r\n\r\nup"), "{echoed}");
    // The shop sets a timer for a moment long past: the leader fires it
    // on its next look, and the shop's `rang` writes under the call's
    // prefix.
    let target = "/default/shop/ring?key=k&arg=1";
    let set = http(addr, "POST", target, "");
    assert!(set.ends_with("\r\n\r\nset"), "{set}");
    let mut taken = String::new();
    assert!(
        console.rounds_until("send", |_| {
            taken = http(addr, "POST", "/default/shop/take?key=k", "");
            taken.ends_with("\r\n\r\nctx rang")
        }),
        "{taken}"
    );
    // One whose handler writes on two shards runs across them.
    drop(ask_for(&mut console, "split app/shop/m", 1, "ok"));
    let both = http(addr, "POST", "/default/shop/ring?key=a&key=z&arg=1", "");
    assert!(both.ends_with("\r\n\r\nset"), "{both}");
    for key in ["a", "z"] {
        let take = format!("/default/shop/take?key={key}");
        let took = console.rounds_until("send", |_| {
            taken = http(addr, "POST", &take, "");
            taken.ends_with("\r\n\r\nctx rang")
        });
        assert!(took, "{key}: {taken}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn an_app_with_a_handler_answers_every_request_under_its_path() {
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
    let bogus = dir.path().join("bogus.wasm");
    std::fs::write(&bogus, b"not wasm").unwrap();
    let unfit = ask_for(
        &mut console,
        &format!("install default site {}", bogus.display()),
        1,
        "error: ",
    );
    assert!(unfit.ends_with("the body is not Wasm"), "{unfit}");
    drop(ask_for(
        &mut console,
        "sizes default body 1000 code 1000 functions 10 globals 10",
        1,
        "ok: ",
    ));
    let large = ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "error: ",
    );
    assert!(
        large.contains("default takes no such app: the body holds")
            && large.ends_with("more than 1000"),
        "{large}"
    );
    drop(ask_for(&mut console, "sizes default default", 1, "ok: "));
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let hello = http_until(
        &mut console,
        (addr, "GET", "/default/site/"),
        "HTTP/1.1 200 ",
    );
    assert!(hello.ends_with("\r\n\r\nhello"), "{hello}");
    let added = http(addr, "POST", "/default/site/count", "");
    assert!(added.ends_with("\r\n\r\n1"), "{added}");
    let counted = http(addr, "GET", "/default/site/count", "");
    assert!(counted.ends_with("\r\n\r\n1"), "{counted}");
    let refused = http(addr, "GET", "/default/site/add", "");
    assert!(
        refused.starts_with("HTTP/1.1 403 "),
        "a GET only reads: {refused}"
    );
    let unrouted = http(addr, "GET", "/default/site/nowhere", "");
    assert!(unrouted.starts_with("HTTP/1.1 404 "), "{unrouted}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/apps.md#see-what-fails
//# Whoever visits sees a `500`; the reason is the operator's alone.
#[test]
fn an_operator_reads_why_an_app_failed_and_how_long_its_pages_took() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--http",
            "127.0.0.1:0",
            "--metrics",
            "127.0.0.1:0",
            "--found",
        ],
        dir.path(),
    );
    let calling = console.read(1);
    let metrics = super::metrics_at(&console);
    let addr = calling.strip_prefix("calling apps over HTTP at http://");
    let addr = addr.unwrap_or_else(|| panic!("calling: {calling:?}"));
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let none = ask_for(&mut console, "errors default site", 1, "ok: ");
    assert!(none.contains("failed to answer no request here"), "{none}");
    let hello = (addr, "GET", "/default/site/");
    drop(http_until(&mut console, hello, "HTTP/1.1 200 "));
    let failed = http(addr, "GET", "/default/site/panic?of=it", "");
    assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
    assert!(
        !failed.contains("gave up"),
        "a visitor is not told why: {failed}"
    );

    // The request, the panic's three lines, and what became of the call.
    let told = console.ask("errors default site", 5);
    assert!(
        told.contains(" failed once: /panic?of=it, last 0 s ago"),
        "{told}"
    );
    assert!(told.contains("\n    the handler gave up"), "{told}");
    let pages = console.ask("pages default site", 2);
    assert!(pages.starts_with("ok: of "), "{pages}");
    assert!(pages.contains(" other drawn "), "{pages}");
    let other = console.ask("errors default other", 1);
    assert!(
        other.contains("other failed to answer no request here"),
        "{other}"
    );
    let unknown = console.ask("errors nowhere site", 1);
    assert_eq!(unknown, "error: there is no space nowhere");

    let page = http_get(&metrics, "/metrics");
    assert!(
        page.contains("oleaph_app_failures_total{shard=\"1\",app=\"site\"} 1\n"),
        "{page}"
    );
    assert!(page.contains("oleaph_app_views_total{space="), "{page}");
    drop(console.quit());

    // What it printed is on the disk of the node, with what was asked.
    let logs = dir.path().join("logs").join("apps");
    let logs = Logs::open(logs, Limits::default()).unwrap();
    let site = Owner::new(SpaceId::DEFAULT.get().into(), "site").unwrap();
    let found = logs.find(&site, &Query::last(10)).unwrap();
    // A request that came before the node knew that the app answers HTTP
    // called a procedure without a name, which failed too.
    let visits = found.entries().iter();
    let mut visits = visits.filter(|entry| entry.work().trigger() == Trigger::Http);
    let (Some(entry), None) = (visits.next(), visits.next()) else {
        panic!("one request failed: {found:?}");
    };
    assert_eq!(entry.work().asked(), "/panic");
    assert_eq!(entry.shard(), 1);
    assert!(entry.outcome().reason().is_some(), "{entry:?}");
    let mut lines = entry.lines().iter();
    assert!(
        lines.any(|line| line.level() == Level::Error && line.text().contains("panicked")),
        "{entry:?}"
    );
}

/// The handler, with a custom section of `more` bytes after it, which
/// changes nothing it does.
pub(super) fn padded(more: usize) -> Vec<u8> {
    let named = [b"\x06images".as_slice(), &vec![7; more]].concat();
    let mut left = u32::try_from(named.len()).unwrap();
    let mut length = Vec::new();
    while left >= 0x80 {
        length.push(u8::try_from(left & 0x7f).unwrap() | 0x80);
        left >>= 7;
    }
    length.push(u8::try_from(left).unwrap());
    let handler = std::fs::read(WEB_GUEST).unwrap();
    [handler, vec![0], length, named].concat()
}

#[test]
fn an_app_larger_than_a_command_of_the_log_installs() {
    let dir = tempfile::tempdir().unwrap();
    let args = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--http",
        "127.0.0.1:0",
        "--found",
    ];
    let mut console = Console::start(&args, dir.path());
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let large = dir.path().join("large.wasm");
    std::fs::write(&large, padded(65 << 20)).unwrap();
    let install = format!("install default site {}", large.display());
    let refused = ask_for(&mut console, &install, 1, "error: ");
    assert!(refused.ends_with("more than 67108864"), "{refused}");
    drop(ask_for(
        &mut console,
        "sizes default body 104857600 code 12582912 functions 50000 globals 1000",
        1,
        "ok: ",
    ));
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let hello = http_until(
        &mut console,
        (addr.as_str(), "GET", "/default/site/"),
        "HTTP/1.1 200 ",
    );
    assert!(hello.ends_with("\r\n\r\nhello"), "{hello}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// A node that serves the apps it installs below `apps.test`, each at an
/// origin of its own, and the address it answers HTTP at.
fn at_origins(dir: &std::path::Path) -> (Console, String) {
    let console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--http",
            "127.0.0.1:0",
            "--http-apps",
            "http://apps.test",
            "--found",
        ],
        dir,
    );
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    (console, addr)
}

#[test]
fn an_app_answers_at_an_origin_of_its_own_when_the_node_gives_it_one() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = at_origins(dir.path());
    let addr = addr.as_str();
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let moved = http_until(
        &mut console,
        (addr, "GET", "/default/site/count"),
        "HTTP/1.1 308 ",
    );
    assert!(
        moved
            .to_ascii_lowercase()
            .contains("\r\nlocation: http://site.default.apps.test/count\r\n"),
        "{moved}"
    );
    // The node moves the caller as soon as it reads of the app in the meta
    // shard, which may be before the shard's leader has installed it.
    let mut hello = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            hello = http_to(addr, "site.default.apps.test", ("GET", "/"), "");
            hello.ends_with("\r\n\r\nhello")
        }),
        "{hello}"
    );
    let added = http(addr, "POST", "/default/site/count", "");
    assert!(added.ends_with("\r\n\r\n1"), "calls are not moved: {added}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// The version of an app whose body `file` holds.
pub(super) fn edition_of(file: &str) -> Edition {
    Edition::of(Digest::component(&std::fs::read(file).unwrap()))
}

#[test]
fn a_version_is_tried_beside_the_one_that_runs_then_switched_to_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = at_origins(dir.path());
    let addr = addr.as_str();
    let first = unchanged(dir.path());
    let (old, new) = (edition_of(&first), edition_of(WEB_GUEST));
    let early = ask_for(
        &mut console,
        &format!("try default site {WEB_GUEST}"),
        1,
        "error: default",
    );
    assert!(early.contains("keeps no such"), "no app yet: {early}");
    drop(ask_for(
        &mut console,
        &format!("install default site {first}"),
        1,
        "ok: default's shards install it",
    ));
    let runs = "/default/site/echo?arg=a";
    let echoed = http_until(&mut console, (addr, "GET", runs), "HTTP/1.1 200 ");
    assert!(echoed.ends_with("\r\n\r\na"), "{echoed}");
    let tried = ask_for(
        &mut console,
        &format!("try default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    );
    assert!(
        tried.ends_with(&format!(": version {new} of site")),
        "{tried}"
    );
    let preview = format!("0{new}-site.default.apps.test");
    let mut hello = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            hello = http_to(addr, &preview, ("GET", "/"), "");
            hello.ends_with("\r\n\r\nhello")
        }),
        "{hello}"
    );
    assert!(hello.contains("x-robots-tag: noindex\r\n"), "{hello}");
    let refused = http_to(addr, &preview, ("POST", "/count"), "");
    assert!(refused.starts_with("HTTP/1.1 403 "), "{refused}");
    let lost = http_to(
        addr,
        "0123456789abc-site.default.apps.test",
        ("GET", "/"),
        "",
    );
    assert!(lost.starts_with("HTTP/1.1 404 "), "{lost}");
    let still = http(addr, "GET", runs, "");
    assert!(still.ends_with("\r\n\r\na"), "it runs as it did: {still}");
    let shown = console.ask("apps", 1);
    assert!(shown.contains(&format!(" tried {new}")), "{shown}");

    drop(ask_for(
        &mut console,
        &format!("switch default site {new}"),
        1,
        "ok: default's shards install it",
    ));
    let home = "site.default.apps.test";
    assert!(
        console.rounds_until("keep", |_| {
            hello = http_to(addr, home, ("GET", "/"), "");
            hello.ends_with("\r\n\r\nhello")
        }),
        "{hello}"
    );
    assert!(!hello.contains("x-robots-tag"), "{hello}");
    let added = http_to(addr, home, ("POST", "/count"), "");
    assert!(added.ends_with("\r\n\r\n1"), "it writes now: {added}");
    let back = ask_for(&mut console, "rollback default site", 1, "ok: ");
    assert!(
        back.ends_with(&format!(": version {old} of site")),
        "{back}"
    );
    let again = http_until(&mut console, (addr, "GET", runs), "HTTP/1.1 200 ");
    assert!(again.ends_with("\r\n\r\na"), "{again}");
    // It went back, and what the other wrote stays.
    let kept = http_to(addr, &preview, ("GET", "/count"), "");
    assert!(kept.ends_with("\r\n\r\n1"), "{kept}");
    let further = console.ask("rollback default site", 1);
    assert!(
        further.contains("no version of site from before"),
        "{further}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Answers, until the test ends, whoever asks for a `TXT` record at the
/// address it returns: that `_oleaph.site.example` says `site.default`, and
/// that there is no other name.
fn name_server() -> std::net::SocketAddr {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    drop(std::thread::spawn(move || {
        let mut asked = [0; 512];
        while let Ok((_, from)) = socket.recv_from(&mut asked) {
            let (id, rest) = asked.split_first_chunk::<2>().unwrap();
            // Past the counts, the name asked for ends with the root's label.
            let (_, rest) = rest.split_first_chunk::<10>().unwrap();
            let name = rest.split(|byte| *byte == 0).next().unwrap();
            let is_known = name.eq_ignore_ascii_case(b"\x07_oleaph\x04site\x07example");
            let mut answer = id.to_vec();
            // An answer to a recursive question, of one record or `NXDOMAIN`.
            answer.extend([0x81, if is_known { 0x80 } else { 0x83 }]);
            answer.extend([0, 1, 0, u8::from(is_known), 0, 0, 0, 0]);
            answer.extend([name, b"\0\0\x10\0\x01"].concat());
            if is_known {
                answer.extend(b"\xc0\x0c\0\x10\0\x01\0\0\0\x3c\0\x0d\x0csite.default");
            }
            let _sent = socket.send_to(&answer, from).unwrap();
        }
    }));
    addr
}

#[test]
fn an_app_answers_at_a_domain_that_names_it_and_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let names = name_server().to_string();
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    args.extend(["--http", "127.0.0.1:0", "--http-apps", "http://apps.test"]);
    args.extend(["--http-domains", &names]);
    let mut console = Console::start(&args, dir.path());
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    let addr = addr.as_str();
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let mut origin = String::new();
    assert!(
        console.rounds_until("keep", |_| {
            origin = http_to(addr, "site.default.apps.test", ("GET", "/domain"), "");
            origin.ends_with("\r\n\r\nnone")
        }),
        "{origin}"
    );
    let own = http_to(addr, "Site.example", ("GET", "/domain"), "");
    assert!(own.ends_with("\r\n\r\nsite.example"), "{own}");
    let served = http(addr, "GET", "/_domains?domain=site.example", "");
    assert!(served.starts_with("HTTP/1.1 200 "), "{served}");
    let unserved = http(addr, "GET", "/_domains?domain=else.example", "");
    assert!(unserved.starts_with("HTTP/1.1 404 "), "{unserved}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/queries.md#over-http
//# so a node answers `403` for the other spaces
#[test]
fn a_node_answers_the_queries_of_a_space_it_is_told_to() {
    let asked = |flags: &[&str], (path, query): (&str, &str), wanted: &str| {
        let dir = tempfile::tempdir().unwrap();
        let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
        args.extend(["--http", "127.0.0.1:0", "--found"]);
        args.extend(flags);
        let mut console = Console::start(&args, dir.path());
        let calling = console.read(1);
        let addr = calling
            .strip_prefix("calling apps over HTTP at http://")
            .unwrap_or_else(|| panic!("calling: {calling:?}"))
            .to_owned();
        let mut answer = String::new();
        assert!(
            console.rounds_until("keep", |_| {
                answer = http(&addr, "POST", path, query);
                answer.starts_with(wanted)
            }),
            "{answer}"
        );
        drop(console.quit());
        answer
    };
    let open = ["--http-gql", "default"];
    let gql = "/default/_gql";
    let query = r#"{"query": "MATCH (n) RETURN count(*) + $x AS n", "parameters": {"x": 1}}"#;
    let answer = asked(&open, (gql, query), "HTTP/1.1 200 ");
    assert!(
        answer.ends_with(r#"{"columns":["n"],"rows":[[1]]}"#),
        "{answer}"
    );
    let sql = r#"{"query": "SELECT count(*) + $1 AS n FROM person", "parameters": [1]}"#;
    let same = asked(&open, ("/default/_sql", sql), "HTTP/1.1 200 ");
    assert!(
        same.ends_with(r#"{"columns":["n"],"rows":[[1]]}"#),
        "{same}"
    );
    let _closed = asked(&[], (gql, query), "HTTP/1.1 403 ");
    let change = r#"{"query": "INSERT (:Person)"}"#;
    let denied = asked(&open, (gql, change), "HTTP/1.1 403 ");
    assert!(denied.contains("permission denied"), "{denied}");
}

/// Opens a `WebSocket` to `target` at `addr`: the connection, once the
/// node said that it opened.
fn websocket(addr: &str, target: &str) -> std::net::TcpStream {
    websocket_with(addr, target, "")
}

/// As [`websocket`], asked for with `headers` too.
fn websocket_with(addr: &str, target: &str, headers: &str) -> std::net::TcpStream {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET {target} HTTP/1.1\r\nhost: oleaph\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n{headers}\r\n"
    )
    .unwrap();
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.extend(byte);
    }
    let head = String::from_utf8(head).unwrap();
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    stream
}

/// The next message of text on `stream`, of less than 64 KiB.
fn heard(stream: &mut std::net::TcpStream) -> String {
    let mut head = [0; 2];
    stream.read_exact(&mut head).unwrap();
    let [kind, length] = head;
    assert_eq!(kind, 0x81, "a whole message of text");
    let length = if length == 126 {
        let mut long = [0; 2];
        stream.read_exact(&mut long).unwrap();
        u16::from_be_bytes(long)
    } else {
        u16::from(length)
    };
    let mut text = vec![0; usize::from(length)];
    stream.read_exact(&mut text).unwrap();
    String::from_utf8(text).unwrap()
}

#[test]
fn what_an_app_publishes_reaches_its_websockets_whoever_calls_it() {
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
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let _hello = http_until(
        &mut console,
        (addr, "GET", "/default/site/"),
        "HTTP/1.1 200 ",
    );
    let mut socket = websocket(addr, "/default/site/room");
    let said = http(addr, "POST", "/default/site/say", "hi");
    assert!(said.ends_with("\r\n\r\nsaid"), "{said}");
    assert_eq!(heard(&mut socket), "hi", "by the handler");
    // A timer for a moment long past fires on the leader's next look.
    let set = http(addr, "POST", "/default/site/later", "1");
    assert!(set.ends_with("\r\n\r\nset"), "{set}");
    console.after("send");
    assert_eq!(heard(&mut socket), "rang 10", "by a timer's procedure");
    assert!(console.quit().is_empty(), "nothing more");
}

/// A BFT space installs what the controller its charter names signs,
/// from outside, and nothing of anyone else.
/// A node that alone decides the BFT space `ledger`, whose controller
/// is the client of the first of `clients`: its console, where it answers
/// HTTP, and its charter.
pub(super) fn committee_of_one(
    dir: &std::path::Path,
    clients: (&std::path::Path, &std::path::Path),
) -> (Console, String, String) {
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let charter = dir.join("charter");
    let controller = principal_of(clients.0);
    std::fs::write(
        &charter,
        format!(
            "shard 40\nspace 7 ledger\ncontroller {controller}\n{}",
            alone(dir, 40, &listen)
        ),
    )
    .unwrap();
    let charter = charter.to_str().unwrap().to_owned();
    let (client_key, stranger_key) = (key_of(clients.0), key_of(clients.1));
    let args = [
        "--id",
        "1",
        "--listen",
        &listen,
        "--client",
        &client_key,
        "--client",
        &stranger_key,
        "--bft",
        &charter,
        "--http",
        "127.0.0.1:0",
        "--found",
    ];
    let console = Console::start(&args, dir);
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    (console, addr, charter)
}

/// Runs `oleaph` once with `command`, joining as the client of `joins`,
/// on the space `ledger` of `charter`.
pub(super) fn on_ledger(
    (command, joins, charter): (&str, &std::path::Path, &str),
    rest: &[&str],
) -> (bool, String) {
    let common = [
        "--dir",
        joins.to_str().unwrap(),
        "--charter",
        charter,
        "--space",
        "ledger",
    ];
    once(command, &[common.as_slice(), rest].concat())
}

/// What `oleaph apps` says once `ledger` installed `file` as `app`.
fn took(app: &str, file: &str) -> (bool, String) {
    let version = edition_of(file);
    let done = format!("ok: ledger's shards installed it: version {version} of {app}");
    (true, done)
}

#[test]
fn an_app_on_a_bft_space_calls_out_and_takes_the_answer() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let (port, serving) = price_server();
    let place = format!("127.0.0.1:{port}");
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = (true, "ok: ledger's shards installed it".to_owned());
    assert_eq!(
        on_ledger(ours, &["install", "shop", GUEST]),
        took("shop", GUEST)
    );
    assert_eq!(on_ledger(ours, &["outcalls", &place]), installed);
    let target = format!("/ledger/shop/fetch?key=k&arg=http://{place}/price");
    let asked = http(&addr, "POST", &target, "");
    assert!(asked.ends_with("\r\n\r\nasked"), "{asked}");
    let mut taken = String::new();
    assert!(
        console.rounds_until("send", |_| {
            taken = http(&addr, "POST", "/ledger/shop/take?key=k", "");
            taken.ends_with("\r\n\r\nctx 200 price")
        }),
        "{taken}"
    );
    let request = serving.join().unwrap().to_ascii_lowercase();
    assert!(request.contains("idempotency-key: "), "{request}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// A node outside the committee believes it of what its apps publish, as
/// the committee's own node hands it out as it applies it.
#[test]
fn what_an_app_on_a_bft_space_publishes_reaches_the_websockets_of_every_node() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    assert_eq!(
        on_ledger(ours, &["install", "site", WEB_GUEST]),
        took("site", WEB_GUEST)
    );

    let written = std::fs::read_to_string(&charter).unwrap();
    let member = written
        .split_whitespace()
        .skip_while(|word| *word != "member");
    let [listen, transport] = [2, 3].map(|at| member.clone().nth(at).unwrap());
    let peer = format!("1={listen},{transport}");
    let gate_dir = tempfile::tempdir().unwrap();
    let gate_key = key_of(gate_dir.path());
    let gate_listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let args = [
        "--id",
        "2",
        "--listen",
        &gate_listen,
        "--peer",
        &peer,
        "--charter",
        &charter,
        "--http",
        "127.0.0.1:0",
    ];
    let mut gate = Console::start(&args, gate_dir.path());
    let calling = gate.read(1);
    let gate_addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    drop(ask_for(
        &mut console,
        &format!("add 2 {gate_listen} {gate_key}"),
        1,
        "ok",
    ));
    let served = gate.rounds_until("send", |_| {
        http(&gate_addr, "GET", "/ledger/site/", "").starts_with("HTTP/1.1 200 ")
    });
    assert!(served, "the gateway serves the committee's app");
    let mut near = websocket(&addr, "/ledger/site/room");
    let mut far = websocket(&gate_addr, "/ledger/site/room");
    // The two nodes learn of each other as each next looks: what is
    // published before reaches no one at the other.
    let briefly = std::time::Duration::from_millis(500);
    far.set_read_timeout(Some(briefly)).unwrap();
    let reached = console.rounds_until("send", |_| {
        let said = http(&addr, "POST", "/ledger/site/say", "hi");
        assert!(said.ends_with("\r\n\r\nsaid"), "{said}");
        far.peek(&mut [0]).is_ok()
    });
    assert!(reached, "at the gateway");
    far.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    // What no request at either asked for: a timer long due.
    let set = http(&gate_addr, "POST", "/ledger/site/later", "1");
    assert!(set.ends_with("\r\n\r\nset"), "{set}");
    console.after("send");
    for stream in [&mut near, &mut far] {
        assert_eq!(heard(stream), "hi");
        let after = std::iter::repeat_with(|| heard(stream)).find(|text| text != "hi");
        assert_eq!(after.as_deref(), Some("rang 10"));
    }
    assert!(gate.quit().is_empty(), "nothing more");
    assert!(console.quit().is_empty(), "nothing more");
}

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
    refused(&["history", "shop"], "a committee keeps it");
    refused(&["try", "lost", WEB_GUEST], "no app of that name");
}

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
    let rang = console.rounds_until("send", |_| {
        http(&addr, "GET", "/ledger/web/count", "").ends_with("\r\n\r\n11")
    });
    assert!(rang, "its handler adds ten");
    // Nothing but its timer wakes the shard for a job's next round: reads
    // make no block.
    let began = http(&addr, "POST", "/ledger/web/every", "");
    assert!(began.ends_with("\r\n\r\ndone"), "{began}");
    let twice = console.rounds_until("send", |_| {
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

/// A node whose one replica keeps the space `ledger`, of shard 40,
/// alone, and the registry, shard 90, that the space's splits go
/// through, where the key of `keeps.1` controls the apps: its console, where
/// it answers HTTP, and the files, in `keeps.0`, of the registry's charter
/// and of what the console registers.
pub(super) fn registered_committee(
    keeps: (&std::path::Path, &std::path::Path),
) -> (Console, String, [String; 2]) {
    registered_committee_with(keeps, &[])
}

/// As [`registered_committee`] does, of a node that runs with `more` too.
pub(super) fn registered_committee_with(
    keeps: (&std::path::Path, &std::path::Path),
    more: &[&str],
) -> (Console, String, [String; 2]) {
    let (dir, client_dir) = keeps;
    let listen = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let member = alone(dir, 40, &listen);
    let seat = alone(dir, 90, &listen);
    let controller = principal_of(client_dir);
    let charter = format!("shard 40\nspace 7 ledger\n{member}");
    let [registry, ledger, file] = ["registry", "ledger", "registration"]
        .map(|name| dir.join(name).to_str().unwrap().to_owned());
    std::fs::write(&registry, format!("shard 90\nregistry\n{seat}")).unwrap();
    std::fs::write(&ledger, format!("{charter}controller {controller}\n")).unwrap();
    let client_key = key_of(client_dir);
    let args = [
        "--id",
        "1",
        "--listen",
        &listen,
        "--client",
        &client_key,
        "--bft",
        &registry,
        "--bft",
        &ledger,
        "--charter",
        &registry,
        "--http",
        "127.0.0.1:0",
    ];
    let mut console = Console::start(&[&args[..], more].concat(), dir);
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    enrol(&mut console, dir, &file);
    enter(&mut console, &file, &charter);
    (console, addr, [registry, file])
}

/// The members of each shard run the call themselves, so neither believes
/// the node that coordinates it of what it read on the other.
#[test]
fn an_app_on_a_bft_space_runs_across_the_shards_a_split_made() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keeps = (dir.path(), client_dir.path());
    let (mut console, addr, [registry, file]) = registered_committee(keeps);
    let ours = |command: &str, rest: &[&str]| {
        on_ledger((command, client_dir.path(), registry.as_str()), rest)
    };
    let installed = (true, "ok: ledger's shards installed it".to_owned());
    assert_eq!(
        ours("apps", &["install", "shop", GUEST]),
        took("shop", GUEST)
    );
    let grant = ["grant", "shop", "read:users/", "write:users/"];
    assert_eq!(ours("apps", &grant), installed);
    for (key, value) in [("users/1", "one"), ("users/1z", "last")] {
        let put = ours("client", &["put", key, value]);
        assert!(put.1.starts_with("committed at"), "{put:?}");
    }
    split_ledger(&mut console, dir.path(), (&file, "users/1z"));

    // It moves users/1, on the first shard, to users/2, on the second, and
    // lists what both hold.
    let shared = http(&addr, "POST", "/ledger/shop/share?shared=users%2F", "");
    assert!(shared.starts_with("HTTP/1.1 200 "), "{shared}");
    assert!(
        shared.contains("one") && shared.contains("last"),
        "{shared}"
    );
    let (read, moved) = ours("client", &["get", "users/2"]);
    assert!(read && moved.starts_with("users/2 = one"), "{moved}");
    let (_, left) = ours("client", &["get", "users/1"]);
    assert!(left.starts_with("users/1 = (none)"), "{left}");

    // A request its caller signed does so too, once however often it is
    // sent: sent again, it is answered as it was at first.
    let put = ours("client", &["put", "users/1", "two"]);
    assert!(put.1.starts_with("committed at"), "{put:?}");
    let share = ("POST", "/ledger/shop/share?shared=users%2F");
    let (request, _) = signed_request(share, 1);
    let first = respond(&addr, &request);
    let shown = String::from_utf8_lossy(&first).into_owned();
    assert!(shown.starts_with("HTTP/1.1 200 "), "{shown}");
    assert!(shown.contains("two"), "{shown}");
    let (_, since) = ours("client", &["put", "users/1", "three"]);
    assert!(since.starts_with("committed at"), "{since}");
    let body = |response: &[u8]| {
        let text = String::from_utf8_lossy(response).into_owned();
        text.split_once("\r\n\r\n").unwrap().1.to_owned()
    };
    assert_eq!(body(&respond(&addr, &request)), body(&first));
    let (_, kept) = ours("client", &["get", "users/1"]);
    assert!(kept.starts_with("users/1 = three"), "it ran once: {kept}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// The keys of the two apps lie on two shards, so the message goes from one
/// to the other, and its reply back, each on the proof its shard gives.
#[test]
fn an_app_on_a_bft_space_hands_messages_and_answers_on_after_a_split() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keeps = (dir.path(), client_dir.path());
    let (mut console, addr, [registry, file]) = registered_committee(keeps);
    let ours = ("apps", client_dir.path(), registry.as_str());
    // Each app has a key more, which says that it was set up.
    for (app, keys) in [("cart", ["k"].as_slice()), ("shop", &["k", "m"])] {
        assert_eq!(on_ledger(ours, &["install", app, GUEST]), took(app, GUEST));
        for key in keys {
            let target = format!("/ledger/{app}/set-get?key={key}&arg=v");
            let set = http(&addr, "POST", &target, "");
            assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
        }
    }
    split_ledger(&mut console, dir.path(), (&file, "app/shop/k"));

    assert_eq!(
        on_ledger(ours, &["install", "till", GUEST]),
        took("till", GUEST)
    );

    let mut told = |from: &str, to: &str, keys: &str| {
        let target = format!("/ledger/{from}/tell?{keys}&arg={to}&arg=echo&arg=hi");
        let sent = http(&addr, "POST", &target, "");
        assert!(sent.ends_with("\r\n\r\nsent"), "{sent}");
        let mut taken = String::new();
        let took = console.rounds_until("send", |_| {
            taken = http(&addr, "POST", &format!("/ledger/{from}/take?{keys}"), "");
            taken.ends_with("\r\n\r\nctx ok hi")
        });
        assert!(took, "{from} to {to}: {taken}");
    };
    told("shop", "cart", "key=k");
    told("cart", "shop", "key=k");
    // One for keys on both shards runs across them, whether the shard of the
    // first of them sent it or the other did.
    told("cart", "shop", "key=a&key=z");
    told("till", "shop", "key=a&key=z");
    // A timer's handler that writes on both shards of an app runs across
    // them, though only one knows that it fired.
    let both = http(&addr, "POST", "/ledger/shop/ring?key=a&key=z&arg=1", "");
    assert!(both.ends_with("\r\n\r\nset"), "{both}");
    for key in ["a", "z"] {
        let take = format!("/ledger/shop/take?key={key}");
        let mut taken = String::new();
        let took = console.rounds_until("send", |_| {
            taken = http(&addr, "POST", &take, "");
            taken.ends_with("\r\n\r\nctx rang")
        });
        assert!(took, "{key}: {taken}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// Who signs as the key of `seed`, its principal, and when what it signs
/// expires: in a minute.
pub(super) fn signer_of(
    seed: u8,
) -> (
    oleaph_http::Signer,
    oleaph_crypto::Principal,
    oleaph_storage::Deadline,
) {
    use oleaph_client::Time as _;
    use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey};
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32]);
    let public = key.verifying_key();
    let now = oleaph_net::Wall::default().now();
    (
        oleaph_http::Signer::new(Chain::direct(public.clone()), key),
        Principal::of(&public),
        oleaph_storage::Deadline::from_millis(now.millis().checked_add(60_000).unwrap()),
    )
}

/// Sends `method` to `target` at `addr`, signed by the key of `seed` for a
/// minute: the whole response, and the principal it is signed as.
fn http_signed(addr: &str, asked: (&str, &str), seed: u8) -> (Vec<u8>, oleaph_crypto::Principal) {
    let (request, principal) = signed_request(asked, seed);
    (respond(addr, &request), principal)
}

/// The request [`http_signed`] sends, to send as often as one likes.
fn signed_request((method, target): (&str, &str), seed: u8) -> (Vec<u8>, oleaph_crypto::Principal) {
    let (signer, principal, expiry) = signer_of(seed);
    let named = method.parse().unwrap();
    let headers = signer
        .headers((&named, "oleaph", target), b"", expiry)
        .unwrap();
    let mut request =
        format!("{method} {target} HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\n");
    for (name, value) in &headers {
        write!(request, "{name}: {}\r\n", value.to_str().unwrap()).unwrap();
    }
    request.push_str("content-length: 0\r\n\r\n");
    (request.into_bytes(), principal)
}

/// The whole response to `request` at `addr`.
fn respond(addr: &str, request: &[u8]) -> Vec<u8> {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    stream.write_all(request).unwrap();
    let mut response = Vec::new();
    let _read = stream.read_to_end(&mut response).unwrap();
    response
}

/// Sends `content` on `stream` as a client's whole binary message.
fn say(stream: &mut std::net::TcpStream, content: &[u8]) {
    let length = u16::try_from(content.len()).unwrap().to_be_bytes();
    // Binary, masked with zeros, of a length in the two bytes after.
    let head = [&[0x82, 0xfe], length.as_slice(), &[0; 4]].concat();
    stream
        .write_all(&[head.as_slice(), content].concat())
        .unwrap();
}

/// The members check each message themselves, as they do a request.
#[test]
fn an_app_on_a_bft_space_is_told_who_speaks_on_a_websocket() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    assert_eq!(
        on_ledger(ours, &["install", "web", WEB_GUEST]),
        took("web", WEB_GUEST)
    );

    let target = "/ledger/web/room";
    let protocol = format!("sec-websocket-protocol: {}\r\n", oleaph_http::SIGNED);
    let mut stream = websocket_with(&addr, target, &protocol);
    let (signer, principal, expiry) = signer_of(1);
    let (mut speaking, opening) =
        oleaph_http::Speaking::opening(signer, ("oleaph", target), 7, expiry).unwrap();
    say(&mut stream, &opening);
    let hello = oleaph_storage::Said::Text("hello".into());
    for _ in 0..2 {
        // The same words twice are two messages.
        say(&mut stream, &speaking.say(&hello, expiry).unwrap());
        let told = heard(&mut stream);
        let shown = format!("{:?}", principal.as_bytes());
        assert!(told.contains(&shown), "{told}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// The committee's members check the request themselves: neither the node
/// that took it in nor its key is who the app is told called.
#[test]
fn an_app_on_a_bft_space_is_told_who_signed_a_request() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    assert_eq!(
        on_ledger(ours, &["install", "shop", GUEST]),
        took("shop", GUEST)
    );
    assert_eq!(
        on_ledger(ours, &["install", "web", WEB_GUEST]),
        took("web", WEB_GUEST)
    );

    let unsigned = http(&addr, "GET", "/ledger/shop/caller", "");
    assert!(unsigned.ends_with("\r\n\r\nanonymous"), "{unsigned}");
    for (method, seed) in [("GET", 1), ("POST", 1), ("POST", 2)] {
        let (said, signer) = http_signed(&addr, (method, "/ledger/shop/caller"), seed);
        let told = [b"principal ".as_slice(), signer.as_bytes()].concat();
        let shown = String::from_utf8_lossy(&said).into_owned();
        assert!(said.ends_with(&told), "{method}: {shown}");
    }
    let handled = http(&addr, "GET", "/ledger/web/caller", "");
    assert!(handled.ends_with("\r\n\r\nAnonymous"), "{handled}");
    let (told, _) = http_signed(&addr, ("GET", "/ledger/web/caller"), 1);
    let told = String::from_utf8_lossy(&told).into_owned();
    assert!(told.contains("\r\n\r\nPrincipal("), "{told}");
    let (counted, _) = http_signed(&addr, ("POST", "/ledger/web/count"), 1);
    assert!(counted.ends_with(b"\r\n\r\n1"), "its handler writes");
    assert!(console.quit().is_empty(), "nothing more");
}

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
