//! Namespaces the operator declares searchable, searched from the console.

use std::time::{Duration, Instant};

use super::{Console, ask_until};

#[test]
fn a_searchable_namespace_finds_what_it_holds_and_forgets_what_it_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_until(&mut console, "namespace notes cft", 1, "ok"));
    drop(ask_until(
        &mut console,
        "put tea {\"title\":\"緑茶の淹れ方\"} in notes",
        1,
        "ok",
    ));
    drop(ask_until(
        &mut console,
        "put cake {\"title\":\"cheesecake\"} in notes",
        1,
        "ok",
    ));
    assert_eq!(
        console.ask("search notes 緑茶", 1),
        "no passage of notes matches",
        "nothing is indexed before the operator asks"
    );
    drop(ask_until(&mut console, "searchable notes text", 1, "ok"));
    // The shard learns it once the install chore next looks, and the
    // indexer reads it all on its next round.
    let found = ask_until(&mut console, "search notes 緑茶", 1, "tea #0");
    assert_eq!(found, "tea #0 緑茶の淹れ方", "{found}");
    // Later changes reach the index as they apply.
    drop(ask_until(
        &mut console,
        "put scone {\"title\":\"抹茶のスコーン\"} in notes",
        1,
        "ok",
    ));
    drop(ask_until(
        &mut console,
        "search notes スコーン",
        1,
        "scone #0",
    ));
    drop(ask_until(&mut console, "del tea in notes", 1, "ok"));
    drop(ask_until(
        &mut console,
        "search notes 緑茶",
        1,
        "no passage of notes matches",
    ));
    assert_eq!(
        console.ask("search notes cheesecake", 1),
        "cake #0 cheesecake",
        "the rest stays"
    );
    assert_eq!(
        console.ask("search diary tea", 1),
        "error: there is no namespace diary",
        "no such namespace"
    );
    // Once it is no longer searchable, the node drops its index.
    drop(ask_until(&mut console, "searchable notes none", 1, "ok"));
    drop(ask_until(
        &mut console,
        "search notes cheesecake",
        1,
        "no passage of notes matches",
    ));
    assert!(console.quit().is_empty(), "nothing more");
}

/// The small model with random weights `oleaph-infer` tests with.
const TINY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../search/infer/tests/tiny.glevemb1"
);

/// The SHA-256 digest of [`TINY`].
const TINY_SHA256: &str = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";

#[test]
fn a_node_with_an_embedder_searches_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let embedder = format!("{TINY_SHA256}={TINY}");
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--embedder",
            &embedder,
            "--found",
        ],
        dir.path(),
    );
    drop(ask_until(&mut console, "namespace notes cft", 1, "ok"));
    drop(ask_until(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_until(
        &mut console,
        "put tea {\"title\":\"緑茶の淹れ方\"} in notes",
        1,
        "ok",
    ));
    let found = ask_until(&mut console, "search notes 緑茶", 1, "tea #0");
    assert_eq!(found, "tea #0 緑茶の淹れ方", "{found}");
    // Words alone would find nothing for this: the model finds the
    // nearest passage anyway.
    assert_eq!(
        console.ask("search notes coffee", 1),
        "tea #0 緑茶の淹れ方",
        "the model's nearest"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has the default namespace, split at `m`, indexed, and searches it
/// through `oleaph client` with the key in `dir`: the client asks the
/// leader of each half, and merges what they found.
pub(super) fn clients_search_across_shards(console: &mut Console, dir: &str, peer: &str) {
    drop(ask_until(console, "searchable default text", 1, "ok"));
    drop(ask_until(console, "put apple 緑茶とりんご", 1, "ok"));
    drop(ask_until(console, "put tea 緑茶の淹れ方", 1, "ok"));
    let started = Instant::now();
    loop {
        let (searched, shown) = super::client(&["--dir", dir, "--peer", peer, "search", "緑茶"]);
        let mut found: Vec<&str> = shown.lines().filter(|line| line.contains('#')).collect();
        found.sort_unstable();
        if found == ["apple #0 緑茶とりんご", "tea #0 緑茶の淹れ方"] {
            assert!(searched, "{shown}");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never found both: {shown}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(ask_until(console, "searchable default none", 1, "ok"));
}

/// An AI keeps a note through `oleaph mcp`, and finds it again by asking.
pub(super) fn an_ai_remembers_and_asks_over_mcp(console: &mut Console, dir: &str, peer: &str) {
    drop(ask_until(console, "searchable default text", 1, "ok"));
    let joining = ["--dir", dir, "--peer", peer];
    let request = |id: u32, tool: &str, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments},"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}}}}}}}}"#
        )
    };
    let remembered = super::mcp(
        &joining,
        &[request(
            1,
            "remember",
            r#"{"text":"予備の鍵は青い鉢の下","tags":["家"]}"#,
        )],
    );
    assert!(remembered.contains(r#""isError":false"#), "{remembered}");
    assert!(remembered.contains(r#""key":"note/"#), "{remembered}");
    let started = Instant::now();
    loop {
        let asked = super::mcp(&joining, &[request(2, "ask", r#"{"question":"鍵はどこ"}"#)]);
        if asked.contains("予備の鍵は青い鉢の下") {
            assert!(asked.contains(r#""answer":"passages""#), "{asked}");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never found: {asked}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(ask_until(console, "searchable default none", 1, "ok"));
}

#[test]
fn a_node_answers_searches_over_http() {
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
    drop(ask_until(&mut console, "namespace notes cft", 1, "ok"));
    drop(ask_until(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_until(
        &mut console,
        "put tea {\"title\":\"green\"} in notes",
        1,
        "ok",
    ));
    let target = "/notes/_search?q=green";
    let started = Instant::now();
    let found = loop {
        let response = super::apps::http(&addr, "GET", target, "");
        if response.contains(r#""key":"tea""#) {
            break response;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never found: {response}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(found.starts_with("HTTP/1.1 200 "), "{found}");
    assert!(found.contains(r#""text":"green""#), "{found}");
    let answered = super::apps::http(&addr, "POST", "/notes/_ask", "which one is green?");
    assert!(answered.starts_with("HTTP/1.1 200 "), "{answered}");
    assert!(
        answered.contains(r#"{"answer":"passages","passages":[{"key":"tea""#),
        "{answered}"
    );
    let missing = super::apps::http_until(&addr, "GET", "/diary/_search?q=green", "HTTP/1.1 404 ");
    assert!(missing.contains("no namespace diary"), "{missing}");
    assert!(console.quit().is_empty(), "nothing more");
}
