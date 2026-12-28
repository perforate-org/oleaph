//! A search engine on one machine, `oleaph search`, over HTTP.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use crate::apps::http_to;
use crate::elsewhere::Server;
use crate::{Console, OLEAPH, ask_for};

/// The arguments of a node on the directory of an engine.
const NODE: [&str; 4] = ["--id", "1", "--listen", "127.0.0.1:0"];

/// The longest that it may take to say what it does next.
const LONG: Duration = Duration::from_secs(60);

/// A running `oleaph search`.
struct Engine {
    dir: PathBuf,
    process: Child,
    addr: String,
    /// The lines it says next.
    said: Receiver<String>,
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
        let lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let (say, said) = channel();
        let _saying = std::thread::spawn(move || {
            for line in lines {
                // Nobody has to listen.
                let _heard = say.send(line.unwrap());
            }
        });
        let first: String = said.recv_timeout(LONG).unwrap();
        let addr = first.strip_prefix("searching at http://");
        let addr = addr.unwrap_or_else(|| panic!("{first}")).to_owned();
        Self {
            dir: dir.to_owned(),
            process,
            addr,
            said,
        }
    }

    /// Asks `method` of `target` with `body`: the status and the body of the
    /// answer.
    fn ask(&self, method: &str, target: &str, body: &str) -> (u16, String) {
        self.answer("localhost", (method, target), body)
    }

    /// The same, showing `key`.
    fn shown(&self, key: &str, asked: (&str, &str), body: &str) -> (u16, String) {
        let host = format!("localhost\r\nauthorization: Bearer {key}");
        self.answer(&host, asked, body)
    }

    fn answer(&self, host: &str, asked: (&str, &str), body: &str) -> (u16, String) {
        let response = http_to(&self.addr, host, asked, body);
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

    /// Waits until it says a line that starts with `start`, before many
    /// others.
    fn says(&self, start: &str) {
        let mut lines = (0..8).map(|_| self.said.recv_timeout(LONG).unwrap());
        assert!(lines.any(|line| line.starts_with(start)), "no {start}");
    }

    /// Kills it.
    fn kill(mut self) {
        self.process.kill().unwrap();
        let _ended = self.process.wait().unwrap();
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

/// None is left running by a test that failed.
impl Drop for Engine {
    fn drop(&mut self) {
        let _ended = self.process.kill();
        let _status = self.process.wait();
    }
}

/// `count` documents that only tell of tea, each its own.
fn teas(count: usize) -> String {
    let teas: Vec<String> = (0..count)
        .map(|at| format!(r#"{{"id": "tea-{at}", "note": "tea"}}"#))
        .collect();
    teas.join("\n")
}

//= docs/search-engine.md#oleaph-search-on-its-own
//# After `200`, searches find the documents already. After `202` they are
//# stored, and found a little later.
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
    let hit = r#"{"hits":[{"id":"b","score":1.0,"text":"b\nred cap","document":{"id": "b", "name": "red cap"}}],"total":1}"#;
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

    // So many that the first search after the crash comes before the index is
    // through with them, and waits.
    engine.put("teas", &teas(5000));
    let engine = engine.after_a_crash();
    assert_eq!(
        engine.found("teas", r#"{"q": "4999"}"#),
        ["tea-4999"],
        "all"
    );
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
fn what_is_found_is_filtered_put_in_order_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::start(dir.path(), &[]);
    engine.put(
        "goods",
        r#"[{"id":"a","name":"linen shirt","price":9800},{"id":"b","name":"wool shirt","price":19800},{"id":"c","name":"silk shirt","price":29800}]"#,
    );
    let asked = r#"{"q": "shirt", "filter": "price < 20000", "sort": ["price:desc"], "limit": 1, "facets": ["price"], "facet_limit": 1, "highlight": ["name"]}"#;
    let hit = r#"{"id":"b","text":"b\nwool shirt","document":{"id":"b","name":"wool shirt","price":19800},"highlight":{"name":"wool <mark>shirt</mark>"}}"#;
    let price = r#"{"values":[{"value":9800,"count":1}],"distinct":2,"min":9800,"max":19800}"#;
    let expected = format!(r#"{{"hits":[{hit}],"total":2,"facets":{{"price":{price}}}}}"#);
    let search = |body| engine.ask("POST", "/indexes/goods/search", body);
    assert_eq!(search(asked), (200, expected));
    let bad = search(r#"{"filter": "price < "}"#);
    assert_eq!(bad.0, 400, "{}", bad.1);
    engine.end();
}

#[test]
fn an_engine_with_keys_answers_whoever_shows_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("key");
    let keyed = ["--admin-key", file.to_str().unwrap()];
    let engine = Engine::start(&dir.path().join("data"), &keyed);
    let first = std::fs::read_to_string(&file).unwrap().trim().to_owned();
    assert_eq!(engine.ask("GET", "/indexes", "").0, 401);
    let goods = r#"[{"id": 1, "of": "tea"}, {"id": 2, "of": "cup"}]"#;
    let put = ("POST", "/indexes/goods/documents");
    assert_eq!(engine.shown(&first, put, goods).0, 200);
    let make = || {
        let terms = r#"{"rights": ["search"], "indexes": ["goods"]}"#;
        let (status, made) = engine.shown(&first, ("POST", "/keys"), terms);
        assert_eq!(status, 201, "{made}");
        ["key", "id"].map(|name| {
            let (_, after) = made.split_once(&format!(r#""{name}":""#)).unwrap();
            after.split_once('"').unwrap().0.to_owned()
        })
    };
    let ([kept, _], [removed, id]) = (make(), make());
    let search = ("POST", "/indexes/goods/search");
    for key in [&kept, &removed] {
        assert_eq!(engine.shown(key, search, "{}").0, 200);
        assert_eq!(engine.shown(key, put, goods).0, 403);
    }
    let remove = format!("/keys/{id}");
    let gone = engine.shown(&first, ("DELETE", &remove), "");
    assert_eq!(gone, (204, String::new()));
    drop(engine);

    let again = Engine::start(&dir.path().join("data"), &keyed);
    assert_eq!(again.shown(&kept, search, "{}").0, 200, "it is kept");
    assert_eq!(again.shown(&removed, search, "{}").0, 401, "it is gone");
    let names = (200, r#"{"indexes":[{"name":"goods"}]}"#.to_owned());
    assert_eq!(again.shown(&first, ("GET", "/indexes"), ""), names);
    again.end();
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
    // A space of this name is there from the start.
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
        drop(ask_for(&mut console, &format!("space {name} cft"), 1, "ok"));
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
    // As a node leaves it that stops once it recorded the space.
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

/// Waits until all of the `count` documents of `goods` have the last `n`,
/// which is `n`, as `server` takes its time.
fn all_have(engine: &Engine, server: &Server, (n, count): (u32, u32)) {
    let expected =
        format!(r#""facets":{{"n":{{"values":[{{"value":{n},"count":{count}}}],"distinct":1"#);
    let asked = r#"{"facets": ["n"], "limit": 1}"#;
    let mut told = String::new();
    for _ in 0..600 {
        (_, told) = engine.ask("POST", "/indexes/goods/search", asked);
        if told.contains(&expected) {
            return;
        }
        server.tell("SELECT pg_sleep(0.1)");
    }
    panic!(
        "{expected}: {told}, {:?}",
        engine.ask("GET", "/sources", "")
    );
}

//= docs/search-engine.md#from-postgresql
//# Nobody else can change the documents of such an index: the request is
//# refused with `409`.
#[test]
fn an_index_is_filled_from_a_table_and_follows_it() {
    let Some(server) = Server::start("") else {
        return;
    };
    let rows = "SELECT i, 'tea ' || i, 0 FROM generate_series(1, 20000) i";
    server.tell(&format!(
        "CREATE TABLE goods (id int PRIMARY KEY, name text, n int);; INSERT INTO goods {rows}"
    ));
    let dir = tempfile::tempdir().unwrap();
    let sources = dir.path().join("sources.json");
    let address = server.address("owner");
    let source = format!(r#"{{"goods": {{"postgres": "{address}", "table": "goods"}}}}"#);
    std::fs::write(&sources, source).unwrap();
    let with = ["--sources", sources.to_str().unwrap()];
    let data = dir.path().join("data");

    // It is killed as it copies, and as it follows.
    let mut engine = Engine::start(&data, &with);
    engine.says("goods: copying");
    engine.kill();
    server.tell("DELETE FROM goods WHERE id % 4 = 0;; UPDATE goods SET n = 1");
    engine = Engine::start(&data, &with);
    engine.says("goods: following");
    all_have(&engine, &server, (1, 15000));
    // What documents were called by one key says nothing by another.
    server.tell("ALTER TABLE goods ALTER id TYPE text USING 'k' || id;; UPDATE goods SET n = 0");
    all_have(&engine, &server, (0, 15000));
    server.tell(
        "ALTER TABLE goods ALTER id TYPE int USING substr(id, 2)::int;; UPDATE goods SET n = 1",
    );
    all_have(&engine, &server, (1, 15000));
    server.crash();
    server.resume();
    server.tell("UPDATE goods SET n = 2");
    engine.kill();
    server.until("NOT EXISTS (SELECT FROM pg_replication_slots WHERE active)");
    engine = Engine::start(&data, &with);
    engine.says("goods: following");
    all_have(&engine, &server, (2, 15000));
    assert_eq!(engine.found("goods", r#"{"q": "7001"}"#), ["7001"]);
    let (_, told) = engine.ask("GET", "/sources", "");
    for part in [
        r#""index":"goods""#,
        r#""table":"goods""#,
        r#""state":"following""#,
    ] {
        assert!(told.contains(part), "{told}");
    }
    for (method, target, body) in [
        ("POST", "/indexes/goods/documents", r#"{"id": 1}"#),
        ("DELETE", "/indexes/goods/documents/1", ""),
        ("DELETE", "/indexes/goods", ""),
    ] {
        assert_eq!(engine.ask(method, target, body).0, 409, "{method} {target}");
    }

    // Without its source, it stays as it is until it is removed.
    engine = engine.again();
    let (_, left) = engine.ask("GET", "/sources", "");
    assert!(left.contains(r#""state":"left""#), "{left}");
    assert!(left.contains("pg_drop_replication_slot"), "{left}");
    all_have(&engine, &server, (2, 15000));
    let put = ("/indexes/goods/documents", r#"{"id": 1}"#);
    assert_eq!(engine.ask("POST", put.0, put.1).0, 409);
    assert_eq!(engine.ask("DELETE", "/indexes/goods", "").0, 204);
    let none = (200, r#"{"sources":[]}"#.to_owned());
    assert_eq!(engine.ask("GET", "/sources", ""), none);
    engine.put("goods", put.1);

    // What was put by hand is not written over.
    engine.end();
    engine = Engine::start(&data, &with);
    engine.says("goods: failing: the index holds documents that are of no table");
    engine.end();
}
