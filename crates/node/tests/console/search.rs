//! Spaces the operator declares searchable, searched from the console.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::{Console, ask_for};

/// What `console` answers to `search`, once an index round found what
/// starts with `expected`: the index keeps up a round after a change.
fn indexed(console: &mut Console, search: &str, expected: &str) -> String {
    let mut answer = String::new();
    assert!(
        console.rounds_until("keep index", |console| {
            answer = console.ask(search, 1);
            answer.starts_with(expected)
        }),
        "{search}: {answer}"
    );
    answer
}

#[test]
fn a_searchable_space_finds_what_it_holds_and_forgets_what_it_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put tea {\"title\":\"緑茶の淹れ方\"} in notes",
        1,
        "ok",
    ));
    drop(ask_for(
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
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    // The shard learns it once the install chore next looks, and the
    // indexer reads it all on its next round.
    let found = indexed(&mut console, "search notes 緑茶", "tea #0");
    assert_eq!(found, "tea #0 緑茶の淹れ方", "{found}");
    // Later changes reach the index as they apply.
    drop(ask_for(
        &mut console,
        "put scone {\"title\":\"抹茶のスコーン\"} in notes",
        1,
        "ok",
    ));
    drop(indexed(&mut console, "search notes スコーン", "scone #0"));
    drop(ask_for(&mut console, "del tea in notes", 1, "ok"));
    drop(indexed(
        &mut console,
        "search notes 緑茶",
        "no passage of notes matches",
    ));
    assert_eq!(
        console.ask("search notes cheesecake", 1),
        "cake #0 cheesecake",
        "the rest stays"
    );
    assert_eq!(
        console.ask("search diary tea", 1),
        "error: there is no space diary",
        "no such space"
    );
    // Once it is no longer searchable, the node drops its index.
    drop(ask_for(&mut console, "searchable notes none", 1, "ok"));
    drop(indexed(
        &mut console,
        "search notes cheesecake",
        "no passage of notes matches",
    ));
    assert!(console.quit().is_empty(), "nothing more");
}

/// The files in `dir` and the directories in it.
fn files(dir: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files(&path)
            } else {
                [path].into()
            }
        })
        .collect()
}

#[test]
fn a_node_that_starts_again_opens_the_indexes_it_saved() {
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("index");
    let first = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let started = |args: &[&str]| Console::start(args, dir.path());
    let mut console = started(&first);
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put tea 緑茶の淹れ方 in notes",
        1,
        "ok",
    ));
    drop(indexed(&mut console, "search notes 緑茶", "tea #0"));
    assert!(console.quit().is_empty(), "nothing more");
    let parts = files(&saved);
    assert_eq!(parts.len(), 2, "a part and the list of parts: {parts:?}");

    let again = &first[..4];
    let mut opened = started(again);
    drop(indexed(&mut opened, "search notes 緑茶", "tea #0"));
    assert!(opened.quit().is_empty(), "nothing more");
    assert_eq!(files(&saved), parts, "nothing was indexed again");

    let mut last = started(again);
    drop(indexed(&mut last, "search notes 緑茶", "tea #0"));
    drop(ask_for(&mut last, "searchable notes none", 1, "ok"));
    assert!(
        last.rounds_until("keep index", |_| files(&saved).is_empty()),
        "what is not searchable is not kept: {:?}",
        files(&saved)
    );
    assert!(last.quit().is_empty(), "nothing more");
}

/// The small model with random weights `oleaph-infer` tests with.
const TINY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../search/infer/tests/tiny.glevemb1"
);

/// The SHA-256 digest of [`TINY`].
const TINY_SHA256: &str = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";

/// What `--embedder` is given for a node to have that model.
pub(super) static EMBEDDER: LazyLock<String> = LazyLock::new(|| format!("{TINY_SHA256}={TINY}"));

#[test]
fn a_node_with_an_embedder_searches_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--embedder",
            &EMBEDDER,
            "--found",
        ],
        dir.path(),
    );
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put tea {\"title\":\"緑茶の淹れ方\"} in notes",
        1,
        "ok",
    ));
    let found = indexed(&mut console, "search notes 緑茶", "tea #0");
    assert_eq!(found, "tea #0 緑茶の淹れ方", "{found}");
    // Words alone would find nothing for this: the model finds the nearest
    // passage anyway, once it embedded it.
    let nearest = indexed(&mut console, "search notes coffee", "tea #0");
    assert_eq!(nearest, "tea #0 緑茶の淹れ方", "{nearest}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// Has the default space, split at `m`, indexed, and searches it
/// through `oleaph client` with the key in `dir`: the client asks the
/// leader of each half, and merges what they found.
pub(super) fn clients_search_across_shards(console: &mut Console, dir: &str, peer: &str) {
    drop(ask_for(console, "searchable default text", 1, "ok"));
    drop(ask_for(console, "put apple 緑茶とりんご", 1, "ok"));
    drop(ask_for(console, "put tea 緑茶の淹れ方", 1, "ok"));
    let mut shown = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            let searched;
            (searched, shown) = super::client(&["--dir", dir, "--peer", peer, "search", "緑茶"]);
            let mut found: Vec<&str> = shown.lines().filter(|line| line.contains('#')).collect();
            found.sort_unstable();
            searched && found == ["apple #0 緑茶とりんご", "tea #0 緑茶の淹れ方"]
        }),
        "never found both: {shown}"
    );
    drop(ask_for(console, "searchable default none", 1, "ok"));
}

/// An AI keeps a note through `oleaph mcp`, and finds it again by asking.
pub(super) fn an_ai_remembers_and_asks_over_mcp(console: &mut Console, dir: &str, peer: &str) {
    drop(ask_for(console, "searchable default text", 1, "ok"));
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
    let mut asked = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            asked = super::mcp(&joining, &[request(2, "ask", r#"{"question":"鍵はどこ"}"#)]);
            asked.contains("予備の鍵は青い鉢の下")
        }),
        "never found: {asked}"
    );
    assert!(asked.contains(r#""answer":"passages""#), "{asked}");
    drop(ask_for(console, "searchable default none", 1, "ok"));
}

//= docs/search.md#over-http
//# a node answers only for the spaces that a `--http-search` names, and `403`
//# for others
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
            "--http-search",
            "notes",
            "--found",
        ],
        dir.path(),
    );
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put tea {\"title\":\"green\"} in notes",
        1,
        "ok",
    ));
    let target = "/notes/_search?q=green";
    let mut found = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            found = super::apps::http(&addr, "GET", target, "");
            found.contains(r#""key":"tea""#)
        }),
        "never found: {found}"
    );
    assert!(found.starts_with("HTTP/1.1 200 "), "{found}");
    assert!(found.contains(r#""text":"green""#), "{found}");
    let answered = super::apps::http(&addr, "POST", "/notes/_ask", "which one is green?");
    assert!(answered.starts_with("HTTP/1.1 200 "), "{answered}");
    assert!(
        answered.contains(r#"{"answer":"passages","passages":[{"key":"tea""#),
        "{answered}"
    );
    let closed = super::apps::http(&addr, "GET", "/default/_search?q=green", "");
    assert!(
        closed.ends_with("default is not open to searches here"),
        "{closed}"
    );
    let missing = super::apps::http(&addr, "GET", "/diary/_search?q=green", "");
    assert!(missing.contains("no space diary"), "{missing}");
    let unjudged = super::apps::http(&addr, "GET", "/notes/_search?q=green&quality=judged", "");
    assert!(unjudged.contains("no judge answered"), "{unjudged}");
    let unread = super::apps::http(&addr, "GET", "/notes/_search?q=green&quality=reranked", "");
    assert!(unread.contains("this node has no reranker"), "{unread}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/search.md#search
//# has a model read the best results again and order them
#[test]
fn a_node_with_a_reranker_reads_what_a_reranked_search_found() {
    let dir = tempfile::tempdir().unwrap();
    let model = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../search/infer/tests/ranker.glevemb1"
    );
    let digest = oleaph_infer::Digest::of(&fs::read(model).unwrap());
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--http",
            "127.0.0.1:0",
            "--http-search",
            "notes",
            "--reranker",
            &format!("{digest}={model}"),
            "--found",
        ],
        dir.path(),
    );
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put tea {\"title\":\"green\"} in notes",
        1,
        "ok",
    ));
    // The best by words alone scores 1, a fixed-point 2^24; read, less.
    let best = r#""score":16777216"#;
    let mut fast = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            fast = super::apps::http(&addr, "GET", "/notes/_search?q=green", "");
            fast.contains(best)
        }),
        "never found: {fast}"
    );
    let asked = "/notes/_search?q=green&quality=reranked";
    let reranked = super::apps::http(&addr, "GET", asked, "");
    assert!(reranked.contains(r#""key":"tea""#), "{reranked}");
    assert!(!reranked.contains(best), "{reranked}");
    // Once the space is searchable as reranked, so is a search that does
    // not say how to rank.
    drop(ask_for(&mut console, "searchable notes reranked", 1, "ok"));
    let mut declared = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            declared = super::apps::http(&addr, "GET", "/notes/_search?q=green", "");
            declared.contains(r#""key":"tea""#) && !declared.contains(best)
        }),
        "never reranked as declared: {declared}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// A judge that takes llama-server's options and finds a passage likely
/// to answer, and the best, when it speaks of matcha.
const JUDGE: &str = r#"#!/usr/bin/env python3
import http.server, json, sys
port = int(sys.argv[sys.argv.index("--port") + 1])
class Judging(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def answer(self, body):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())
    def do_GET(self):
        self.answer({"status": "ok"})
    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        lines = asked["state"].split("Passages:\n", 1)[1].split("\n")
        liked = [0.9 if "抹茶" in line else 0.1 for line in lines]
        answers = {}
        for id, question in asked["questions"].items():
            if question["type"] == "choice":
                answers[id] = {"probabilities": {str(n + 1): p for n, p in enumerate(liked)}}
            else:
                answers[id] = {"noul": liked[int(id[1:]) - 1]}
        self.answer({"answers": answers})
http.server.HTTPServer(("127.0.0.1", port), Judging).serve_forever()
"#;

#[test]
fn a_node_with_a_judge_orders_what_a_judged_search_found() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let server = dir.path().join("judge-server");
    fs::write(&server, JUDGE).unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o755)).unwrap();
    let model = dir.path().join("judge.gguf");
    fs::write(&model, b"weights").unwrap();
    let judge = format!(
        "{}={}",
        oleaph_infer::Digest::of(b"weights"),
        model.display()
    );
    let mut console = Console::start(
        &[
            "--id",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--http",
            "127.0.0.1:0",
            "--http-search",
            "notes",
            "--judge",
            &judge,
            "--judge-server",
            server.to_str().unwrap(),
            "--found",
        ],
        dir.path(),
    );
    let calling = console.read(1);
    let addr = calling
        .strip_prefix("calling apps over HTTP at http://")
        .unwrap_or_else(|| panic!("calling: {calling:?}"))
        .to_owned();
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    drop(ask_for(&mut console, "searchable notes text", 1, "ok"));
    for (key, title) in [("tea", "緑茶の淹れ方、緑茶"), ("scone", "抹茶のスコーン")]
    {
        let put = format!("put {key} {{\"title\":\"{title}\"}} in notes");
        drop(ask_for(&mut console, &put, 1, "ok"));
    }
    // Words alone put the tea first; the judge, matcha.
    let mut fast = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            fast = super::apps::http(
                &addr,
                "GET",
                "/notes/_search?q=%E7%B7%91%E8%8C%B6+%E6%8A%B9%E8%8C%B6",
                "",
            );
            fast.contains(r#""key":"scone""#)
        }),
        "never found: {fast}"
    );
    assert!(fast.contains(r#"{"hits":[{"key":"tea""#), "{fast}");
    let mut judged = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            judged = super::apps::http(
                &addr,
                "GET",
                "/notes/_search?q=%E7%B7%91%E8%8C%B6+%E6%8A%B9%E8%8C%B6&quality=judged",
                "",
            );
            judged.starts_with("HTTP/1.1 200 ")
        }),
        "never judged: {judged}"
    );
    // The judge's 1 + 0.9 for the choice's favourite, halved, takes three
    // quarters; its search place (second of two, so 1/2) the last quarter:
    // (2^23 + 3 * 15_938_355) / 4 as a fixed-point score.
    assert!(
        judged.contains(r#"{"hits":[{"key":"scone","passage":0,"score":14050918"#),
        "{judged}"
    );
    // Once the space is searchable as judged, a search that does not
    // say how to rank is judged, and one that asks for fast is not.
    drop(ask_for(&mut console, "searchable notes judged", 1, "ok"));
    let mut declared = String::new();
    assert!(
        console.rounds_until("keep index", |_| {
            declared = super::apps::http(
                &addr,
                "GET",
                "/notes/_search?q=%E7%B7%91%E8%8C%B6+%E6%8A%B9%E8%8C%B6",
                "",
            );
            declared.contains(r#"{"hits":[{"key":"scone""#)
        }),
        "never judged as declared: {declared}"
    );
    let asked = super::apps::http(
        &addr,
        "GET",
        "/notes/_search?q=%E7%B7%91%E8%8C%B6+%E6%8A%B9%E8%8C%B6&quality=fast",
        "",
    );
    assert!(asked.contains(r#"{"hits":[{"key":"tea""#), "{asked}");
    assert!(console.quit().is_empty(), "nothing more");
}
