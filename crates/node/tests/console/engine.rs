//! A search engine on one machine, `oleaph search`, over HTTP.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::apps::http_to;
use super::{Console, OLEAPH, ask_for};

/// The arguments of a node on the directory of an engine.
const NODE: [&str; 4] = ["--id", "1", "--listen", "127.0.0.1:0"];

/// A running `oleaph search`.
struct Engine {
    dir: PathBuf,
    process: Child,
    addr: String,
}

impl Engine {
    fn start(dir: &Path, more: &[&str]) -> Self {
        let mut process = Command::new(OLEAPH)
            .args(["search", "--listen", "127.0.0.1:0", "--dir"])
            .arg(dir)
            .args(more)
            // It has no console, so one that is closed does not end it.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        let _length = BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        let addr = said.trim_end().strip_prefix("searching at http://");
        let addr = addr.unwrap_or_else(|| panic!("{said}")).to_owned();
        Self {
            dir: dir.to_owned(),
            process,
            addr,
        }
    }

    /// Asks `method` of `target` with `body`: the status and the body of the
    /// answer.
    fn ask(&self, method: &str, target: &str, body: &str) -> (u16, String) {
        let response = http_to(&self.addr, "localhost", (method, target), body);
        let (head, told) = response.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, told.to_owned())
    }

    /// Puts `documents` into `index`, found once it answers.
    fn put(&self, index: &str, documents: &str) {
        let (status, body) = self.ask("POST", &format!("/indexes/{index}/documents"), documents);
        assert_eq!(status, 200, "{body}");
    }

    /// The ids of the documents of `index` that `asked` finds, best first.
    fn found(&self, index: &str, asked: &str) -> Vec<String> {
        let (status, body) = self.ask("POST", &format!("/indexes/{index}/search"), asked);
        assert_eq!(status, 200, "{body}");
        body.split(r#"{"id":""#)
            .skip(1)
            .filter(|hit| hit.contains(r#""score":"#))
            .map(|hit| hit.split('"').next().unwrap().to_owned())
            .collect()
    }

    /// Tells it to end, as a system that stops does, and waits until it did.
    fn end(mut self) {
        let id = self.process.id().to_string();
        let told = Command::new("kill").arg(id).status();
        assert!(told.unwrap().success(), "told to end");
        assert!(self.process.wait().unwrap().success(), "ends cleanly");
    }

    /// The engine on the same directory, after this one ended.
    fn again(self) -> Self {
        let dir = self.dir.clone();
        self.end();
        Self::start(&dir, &[])
    }

    /// The engine on the same directory, after this one was killed.
    fn after_a_crash(mut self) -> Self {
        self.process.kill().unwrap();
        let _ended = self.process.wait().unwrap();
        Self::start(&self.dir, &[])
    }
}

/// `count` documents that only tell of tea, each its own.
fn teas(count: usize) -> String {
    let teas: Vec<String> = (0..count)
        .map(|at| format!(r#"{{"id": "tea-{at}", "note": "tea"}}"#))
        .collect();
    teas.join("\n")
}

#[test]
fn what_is_put_is_found_at_once_and_after_the_engine_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::start(dir.path(), &[]);
    let nothing = (200, r#"{"indexes":[]}"#.to_owned());
    assert_eq!(engine.ask("GET", "/indexes", ""), nothing);
    engine.put(
        "goods",
        r#"[{"id": "a", "name": "linen shirt"}, {"id": "b", "name": "red cap"}, {"id": "a", "name": "wool coat"}]"#,
    );
    assert_eq!(engine.found("goods", r#"{"q": "coat"}"#), ["a"], "the last");
    let none: [&str; 0] = [];
    assert_eq!(engine.found("goods", r#"{"q": "shirt"}"#), none);
    let hit = r#"{"hits":[{"id":"b","score":1.0,"text":"b\nred cap","document":{"id": "b", "name": "red cap"}}]}"#;
    assert_eq!(
        engine.ask("POST", "/indexes/goods/search", r#"{"q": "cap"}"#),
        (200, hit.to_owned())
    );
    for round in 0..20 {
        engine.put("goods", &format!(r#"{{"id": "b", "name": "cap{round}"}}"#));
        let asked = format!(r#"{{"q": "cap{round} "}}"#);
        assert_eq!(engine.found("goods", &asked), ["b"], "round {round}");
    }

    let engine = engine.again();
    assert_eq!(engine.found("goods", r#"{"q": "coat"}"#), ["a"], "again");
    let gone = engine.ask("DELETE", "/indexes/goods/documents/a", "");
    assert_eq!(gone, (204, String::new()));
    assert_eq!(engine.found("goods", r#"{"q": "coat"}"#), none, "removed");
    let nobody = engine.ask("POST", "/indexes/goods/documents/delete", r#"{"ids": []}"#);
    assert_eq!(nobody.0, 204);

    let engine = engine.after_a_crash();
    assert_eq!(engine.found("goods", r#"{"q": "coat"}"#), none, "still");
    assert_eq!(engine.found("goods", r#"{"q": "cap19"}"#), ["b"]);
    let (status, _) = engine.ask("GET", "/indexes/goods/documents/a", "");
    assert_eq!(status, 404);
    let kept = r#"{"id": "b", "name": "cap19"}"#.to_owned();
    assert_eq!(
        engine.ask("GET", "/indexes/goods/documents/b", ""),
        (200, kept)
    );
    engine.end();
}

#[test]
fn an_index_is_removed_with_its_documents() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::start(dir.path(), &[]);
    // More than one page of them.
    let long = "x".repeat(700_000);
    for at in 0..3 {
        engine.put("teas", &format!(r#"{{"id": "long-{at}", "of": "{long}"}}"#));
    }
    engine.put("teas", &teas(30));
    engine.put("cups", r#"{"id": "cup", "note": "tea cup"}"#);
    // A namespace of this name is there from the start.
    engine.put("default", r#"{"id": "pot", "note": "tea pot"}"#);
    assert_eq!(engine.found("default", r#"{"q": "tea"}"#), ["pot"]);
    assert_eq!(engine.ask("DELETE", "/indexes/default", "").0, 204);
    assert_eq!(engine.found("teas", r#"{"q": "tea"}"#).len(), 20);
    let some = engine.found("teas", r#"{"q": "tea", "limit": 7}"#);
    assert_eq!(some.len(), 7);
    assert_eq!(engine.ask("DELETE", "/indexes/teas", "").0, 204);
    let left = (200, r#"{"indexes":[{"name":"cups"}]}"#.to_owned());
    assert_eq!(engine.ask("GET", "/indexes", ""), left);
    let gone = r#"{"q": "tea"}"#;
    assert_eq!(engine.ask("POST", "/indexes/teas/search", gone).0, 404);
    assert_eq!(engine.found("cups", gone), ["cup"], "the other stays");

    let engine = engine.after_a_crash();
    assert_eq!(engine.ask("GET", "/indexes", ""), left);
    engine.put("teas", r#"{"id": "new", "note": "tea"}"#);
    assert_eq!(engine.found("teas", gone), ["new"], "made anew, empty");
    assert_eq!(
        engine.ask("GET", "/indexes/teas/documents/long-2", "").0,
        404
    );
    engine.end();
}

#[test]
fn an_engine_goes_on_from_what_a_node_left() {
    let dir = tempfile::tempdir().unwrap();
    let found = [NODE.as_slice(), &["--found"]].concat();
    let mut console = Console::start(&found, dir.path());
    for name in ["notes", "half"] {
        drop(ask_for(
            &mut console,
            &format!("namespace {name} cft"),
            1,
            "ok",
        ));
    }
    // What it holds is not in its first shard.
    drop(ask_for(&mut console, "split m in notes", 1, "ok"));
    drop(ask_for(
        &mut console,
        "put welcome hello in notes",
        1,
        "ok at",
    ));
    let _said = console.quit();
    // As a node leaves it that stops once it recorded the namespace.
    std::fs::remove_dir_all(dir.path().join("shards/3")).unwrap();

    let engine = Engine::start(dir.path(), &[]);
    let (status, why) = engine.ask("POST", "/indexes/notes/documents", r#"{"id": 1}"#);
    assert_eq!(status, 500, "{why}");
    assert!(why.contains("holds what was not put as documents"), "{why}");
    engine.put("half", r#"{"id": "a", "note": "tea"}"#);
    assert_eq!(engine.found("half", r#"{"q": "tea"}"#), ["a"]);
    engine.put("whole", r#"{"id": "b", "note": "tea"}"#);
    engine.end();

    let mut after = Console::start(&NODE, dir.path());
    let hello = ask_for(&mut after, "get welcome in notes", 1, "hello");
    assert_eq!(hello, "hello", "as it was");
    let moves = after.ask("moves", 3);
    for name in ["half", "whole"] {
        let paged = format!(": {name} .. to pages");
        assert_eq!(moves.matches(&paged).count(), 1, "{moves}");
    }
    let _last = after.quit();
}

#[test]
fn an_engine_with_a_reranker_reads_what_it_finds() {
    let dir = tempfile::tempdir().unwrap();
    let model = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../search/infer/tests/ranker.glevemb1"
    );
    let digest = oleaph_infer::Digest::of(&std::fs::read(model).unwrap());
    let reranker = format!("{digest}={model}");
    let documents = r#"[{"id": "a", "of": "sea"}, {"id": "b", "of": "sea ship"}, {"id": "c", "of": "sea fire"}]"#;
    let scored = |more: &[&str]| {
        let dir = dir.path().join(more.len().to_string());
        let engine = Engine::start(&dir, more);
        engine.put("words", documents);
        let (status, body) = engine.ask("POST", "/indexes/words/search", r#"{"q": "sea"}"#);
        assert_eq!(status, 200, "{body}");
        engine.end();
        body
    };
    assert_ne!(scored(&["--reranker", &reranker]), scored(&[]));
}
