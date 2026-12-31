//! Answers that follow the data, over HTTP from inside a node.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpStream;

use serde_json::{Value, json};

use super::{
    ANSWER_TIMEOUT, Console, WEB_GUEST, ask_for, committee_of_one, committee_with, heard, http,
    http_signed, http_until, on_ledger, signed_headers, took, websocket_with,
};

/// A node that lets anyone ask its space `default` queries, and its address.
fn served(dir: &std::path::Path) -> (Console, String) {
    let node = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let web = ["--http", "127.0.0.1:0", "--http-gql", "default"];
    let console = Console::start(&[node.as_slice(), &web].concat(), dir);
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    (console, addr)
}

/// The messages that come next up to one that tells a moment: the answers
/// among them.
fn told(mut next: impl FnMut() -> Value) -> Vec<Value> {
    let mut answers = Vec::new();
    loop {
        let message = next();
        if message.get("moment").is_some() {
            return answers;
        }
        if message.get("name").is_some() || message.get("ended").is_some() {
            answers.push(message);
        }
    }
}

/// The bodies of the answers told next, once there is one.
fn bodies(mut next: impl FnMut() -> Value) -> Vec<Value> {
    loop {
        let answers = told(&mut next);
        if !answers.is_empty() {
            return answers
                .iter()
                .map(|answer| answer.get("body").cloned().unwrap_or_default())
                .collect();
        }
    }
}

/// Says `message` on the client's side of `socket`.
fn say(socket: &mut TcpStream, message: &Value) {
    let text = message.to_string();
    let length = u16::try_from(text.len()).unwrap();
    // A mask of zeros changes nothing.
    let frame = [
        &[0x81, 0xFE],
        &length.to_be_bytes()[..],
        &[0; 4],
        text.as_bytes(),
    ]
    .concat();
    socket.write_all(&frame).unwrap();
}

const COUNT: &str = r#"{"query": "MATCH (n:Note) RETURN count(*) AS n"}"#;

//= docs/live.md#what-it-promises
//# so a `REVOKE` takes effect on answers that are followed too
//= docs/live.md#what-it-promises
//# One that would be the same as before is not sent.
#[test]
fn what_a_client_follows_is_sent_again_whenever_it_is_another() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = served(dir.path());
    let install = format!("install default site {WEB_GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let page = (addr.as_str(), "GET", "/default/site/count");
    drop(http_until(&mut console, page, "HTTP/1.1 200 "));
    drop(ask_for(&mut console, "gql default INSERT (:Note)", 1, "ok"));

    let mut socket = websocket_with(&addr, "/_live", "");
    let followed = [
        json!({"follow": "count", "path": "/default/site/count"}),
        json!({"follow": "notes", "method": "POST", "path": "/default/_gql", "body": COUNT}),
    ];
    let hear = |from: &mut TcpStream| {
        let mut reader = from.try_clone().unwrap();
        bodies(|| serde_json::from_str(&heard(&mut reader)).unwrap())
    };
    let notes = |count: u32| json!(format!(r#"{{"columns":["n"],"rows":[[{count}]]}}"#));
    say(&mut socket, &followed[0]);
    assert_eq!(hear(&mut socket), [json!("0")]);
    say(&mut socket, &followed[1]);
    assert_eq!(hear(&mut socket), [notes(1)]);

    drop(http(&addr, "POST", "/default/site/count", ""));
    assert_eq!(
        hear(&mut socket),
        [json!("1")],
        "alone, as it alone changed"
    );
    drop(ask_for(&mut console, "gql default INSERT (:Note)", 1, "ok"));
    assert_eq!(hear(&mut socket), [notes(2)]);

    // From the first grant on, nobody sees more than they were granted.
    let grant = "gql default GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Other TO PUBLIC";
    drop(ask_for(&mut console, grant, 1, "ok"));
    assert_eq!(hear(&mut socket), [notes(0)]);

    say(&mut socket, &json!({"leave": "count"}));
    drop(http(&addr, "POST", "/default/site/count", ""));
    say(
        &mut socket,
        &json!({"follow": "bad", "method": "POST", "path": "/default/site/count"}),
    );
    let mut reader = socket.try_clone().unwrap();
    let refused = loop {
        let told: Value = serde_json::from_str(&heard(&mut reader)).unwrap();
        assert!(
            told.get("name").is_none(),
            "nothing of what it left: {told}"
        );
        if told.get("ended").is_some() {
            break told;
        }
    };
    assert_eq!(refused["ended"], "bad");
    assert!(
        refused["why"].as_str().unwrap().contains("only reads"),
        "{refused}"
    );
    drop(console.quit());
}

#[test]
fn the_same_comes_as_server_sent_events() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = served(dir.path());
    drop(ask_for(&mut console, "gql default INSERT (:Note)", 1, "ok"));
    let follow = json!({"follow": "n", "method": "POST", "path": "/default/_gql", "body": COUNT});
    let follow = follow.to_string();
    let mut stream = TcpStream::connect(&addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "POST /_live HTTP/1.1\r\nhost: oleaph\r\ncontent-length: {}\r\n\r\n{follow}",
        follow.len()
    )
    .unwrap();
    let mut lines = BufReader::new(stream).lines().map(Result::unwrap);
    assert_eq!(lines.next().as_deref(), Some("HTTP/1.1 200 OK"));
    let mut next = || {
        let data = lines.find_map(|line| Some(line.strip_prefix("data: ")?.to_owned()));
        serde_json::from_str(&data.unwrap()).unwrap()
    };
    let notes = |count: u32| json!(format!(r#"{{"columns":["n"],"rows":[[{count}]]}}"#));
    assert_eq!(bodies(&mut next), [notes(1)]);
    drop(ask_for(&mut console, "gql default INSERT (:Note)", 1, "ok"));
    assert_eq!(bodies(&mut next), [notes(2)]);
    let bad = http(&addr, "GET", "/_live?site=a", "");
    assert!(bad.starts_with("HTTP/1.1 400 "), "{bad}");
    drop(console.quit());
}

//= docs/live.md#what-it-promises
//# A client is told every few seconds that its answers still stand.
#[test]
fn a_client_is_told_every_few_seconds_that_its_answers_stand() {
    let dir = tempfile::tempdir().unwrap();
    let (console, addr) = served(dir.path());
    let mut socket = websocket_with(&addr, "/_live", "");
    say(
        &mut socket,
        &json!({"follow": "n", "method": "POST", "path": "/default/_gql", "body": COUNT}),
    );
    let mut next = || -> Value { serde_json::from_str(&heard(&mut socket)).unwrap() };
    assert_eq!(told(&mut next).len(), 1);
    for _ in 0..3 {
        let still = next();
        assert!(still.get("moment").is_some(), "{still}");
    }
    drop(console.quit());
}

/// Of a Byzantine fault tolerant space too, by the word of its members, or of
/// the node alone where the app is read so.
#[test]
fn what_an_app_of_a_bft_space_answers_is_followed() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "web", WEB_GUEST]);
    assert_eq!(installed, took("web", WEB_GUEST));

    let mut counted = 0;
    for reads in ["agreed", "one-node"] {
        let done = (true, "ok: ledger's shards installed it".to_owned());
        assert_eq!(on_ledger(ours, &["reads", "web", reads]), done);
        // The node learns how the app is read as it is asked.
        drop(http(&addr, "GET", "/ledger/web/count", ""));
        let mut socket = websocket_with(&addr, "/_live", "");
        let hear = |from: &mut TcpStream| {
            let mut reader = from.try_clone().unwrap();
            bodies(|| serde_json::from_str(&heard(&mut reader)).unwrap())
        };
        say(
            &mut socket,
            &json!({"follow": "count", "path": "/ledger/web/count"}),
        );
        assert_eq!(hear(&mut socket), [json!(counted.to_string())], "{reads}");
        for _ in 0..2 {
            let (written, _) = http_signed(&addr, ("POST", "/ledger/web/count"), 1);
            assert!(written.starts_with(b"HTTP/1.1 200 "));
            counted += 1;
            assert_eq!(hear(&mut socket), [json!(counted.to_string())], "{reads}");
        }
        let signed = signed_headers(("GET", "/ledger/web/caller"), 1);
        let follow = json!({"follow": "me", "path": "/ledger/web/caller", "headers": signed});
        say(&mut socket, &follow);
        let heard = hear(&mut socket);
        let me = heard[0].as_str().unwrap();
        assert!(me.starts_with("Principal("), "{reads}: {me}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// The body of `page` as it comes from what a node keeps, and that alone: every
/// view shows `count`.
fn kept(addr: &str, page: &str, count: u32) {
    let ends = format!("\r\n\r\n{count}");
    for _ in 0..200 {
        let shown = http(addr, "GET", page, "");
        assert!(shown.ends_with(&ends), "{count}: {shown}");
        if shown.contains("cache-status: oleaph; hit\r\n") {
            return;
        }
    }
    panic!("{page} is not kept");
}

//= docs/apps.md#kept-pages
//# Before every answer the node checks that the data and the app are still the
//# same, so a change shows on the next view.
#[test]
fn a_page_is_kept_until_what_it_read_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = served(dir.path());
    let install = format!("install default site {WEB_GUEST}");
    drop(ask_for(&mut console, &install, 1, "ok: "));
    let page = (addr.as_str(), "GET", "/default/site/tally");
    drop(http_until(&mut console, page, "HTTP/1.1 200 "));
    for count in 0..20 {
        kept(&addr, "/default/site/tally", count);
        drop(http(&addr, "POST", "/default/site/count", ""));
    }
    drop(console.quit());
}

#[test]
fn a_page_of_a_bft_space_is_kept_until_what_it_read_changes() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (console, addr, charter) = committee_of_one(dir.path(), keys);
    let ours = ("apps", client_dir.path(), charter.as_str());
    let installed = on_ledger(ours, &["install", "web", WEB_GUEST]);
    assert_eq!(installed, took("web", WEB_GUEST));
    for count in 0..5 {
        kept(&addr, "/ledger/web/tally", count);
        let (written, _) = http_signed(&addr, ("POST", "/ledger/web/count"), 1);
        assert!(written.starts_with(b"HTTP/1.1 200 "));
    }
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_query_of_a_bft_space_is_followed() {
    let (dir, client_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (client_dir.path(), client_dir.path());
    let (mut console, addr, _) = committee_with(&["--http-gql", "ledger"], dir.path(), keys);
    let mut socket = websocket_with(&addr, "/_live", "");
    let query = json!({"query": "MATCH (n:Moss) RETURN count(n) AS n"}).to_string();
    let follow = json!({
        "follow": "a", "method": "POST", "path": "/ledger/_gql", "body": query
    });
    say(&mut socket, &follow);
    for count in 0..3 {
        let mut reader = socket.try_clone().unwrap();
        let heard = bodies(|| serde_json::from_str(&heard(&mut reader)).unwrap());
        let answer = json!({"columns": ["n"], "rows": [[count]]});
        assert_eq!(heard, [json!(answer.to_string())]);
        drop(ask_for(&mut console, "gql ledger INSERT (:Moss)", 1, "ok"));
    }
}

//= docs/live.md#what-can-be-followed
//# A statement that writes is refused.
#[test]
fn a_statement_that_writes_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr) = served(dir.path());
    let mut socket = websocket_with(&addr, "/_live", "");
    let insert = r#"{"query": "INSERT (:Note)"}"#;
    say(
        &mut socket,
        &json!({"follow": "n", "method": "POST", "path": "/default/_gql", "body": insert}),
    );
    let told = told(|| serde_json::from_str(&heard(&mut socket)).unwrap());
    assert_eq!(told[0]["status"], 400, "{told:?}");
    let count = "gql default MATCH (n:Note) RETURN count(*) AS n";
    drop(ask_for(
        &mut console,
        count,
        1,
        r#"ok: {"columns":["n"],"rows":[[0]]}"#,
    ));
    drop(console.quit());
}
