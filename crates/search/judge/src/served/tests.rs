use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use oleaph_infer::{Digest, LoadError, ModelFile};
use tokio::time::timeout;

use super::{Judge, Launch, Readiness, free_port};
use crate::{Misjudged, Passage};

/// A server that takes llama-server's options, notes them in `options`,
/// and answers every question as likely as not.
const ANSWERING: &str = r#"#!/usr/bin/env python3
import http.server, json, sys
open(sys.argv[0] + ".options", "a").write(" ".join(sys.argv[1:]) + "\n")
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
        answers = {}
        for id, question in asked["questions"].items():
            if question["type"] == "choice":
                answers[id] = {"probabilities": {key: 0.5 for key in question["criteria"]}}
            else:
                answers[id] = {"noul": 0.5}
        self.answer({"answers": answers})
http.server.HTTPServer(("127.0.0.1", port), Judging).serve_forever()
"#;

/// A server that stops as it starts, noting each start.
const STOPPING: &str = "#!/bin/sh\necho started >> \"$0.options\"\nexit 1\n";

/// `script` as a program in `dir`, and a model file beside it.
///
/// Another process copies it there: a program someone has open to write
/// does not run, and a server another test starts meanwhile holds every
/// file this process has open until it runs its own program.
fn program(dir: &Path, script: &str) -> (PathBuf, ModelFile) {
    let (text, path) = (dir.join("script"), dir.join("server"));
    fs::write(&text, script).unwrap();
    let mut install = Command::new("install");
    let installed = install.args(["-m", "755"]).args([&text, &path]).status();
    assert!(installed.unwrap().success(), "installed");
    let model = dir.join("model.gguf");
    fs::write(&model, b"weights").unwrap();
    (path, ModelFile::new(model, Digest::of(b"weights")))
}

/// What the server at `program` was started with, a line a start.
fn starts(program: &Path) -> Vec<String> {
    let mut options = program.as_os_str().to_owned();
    options.push(".options");
    fs::read_to_string(options)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Waits for `coming`, but not for ever, as for a server never started.
async fn soon(coming: impl Future<Output = ()>) {
    let within = Duration::from_secs(30);
    assert!(timeout(within, coming).await.is_ok(), "nothing came");
}

#[test]
fn a_free_port_is_found() {
    // The first 1024 are the system's to give.
    assert!(free_port().is_some_and(|port| port >= 1024));
}

#[tokio::test]
async fn a_judge_answers_once_its_server_has_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let (server, model) = program(dir.path(), ANSWERING);
    let judge = Judge::serve(Launch::new(&server, model)).unwrap();
    let texts = ["green tea", "black tea"];
    let passages: Vec<Passage<'_>> = texts.iter().map(|text| Passage::new(None, text)).collect();
    soon(judge.ready()).await;
    assert_eq!(judge.readiness(), Readiness::Ready);
    let judged = judge.judged("tea?", &passages).await.unwrap();
    assert_eq!(judged.len(), 2);
    let started = starts(&server);
    assert_eq!(started.len(), 1, "started once: {started:?}");
    let gguf = dir.path().join("model.gguf");
    let digest = Digest::of(b"weights");
    assert!(
        started[0].starts_with(&format!(
            "--model {} --alias {digest} --host 127.0.0.1 --port ",
            gguf.display()
        )),
        "{started:?}"
    );
    assert!(started[0].ends_with("--ctx-size 16384 --batch-size 16384 --ubatch-size 16384"));
}

#[tokio::test]
async fn a_judge_that_stops_is_started_again_and_not_ready_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let (server, model) = program(dir.path(), STOPPING);
    let judge = Judge::serve(Launch::new(&server, model)).unwrap();
    soon(judge.started(2)).await;
    assert!(judge.starts() >= 2, "started again once it stopped");
    assert_eq!(judge.readiness(), Readiness::Loading);
    assert!(matches!(
        judge.judged("tea?", &[Passage::new(None, "tea")]).await,
        Err(Misjudged::Loading)
    ));
}

#[tokio::test]
async fn a_model_with_another_digest_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let (server, model) = program(dir.path(), ANSWERING);
    let other = ModelFile::new(model.path(), Digest::of(b"other weights"));
    assert!(matches!(
        Judge::serve(Launch::new(&server, other)),
        Err(LoadError::Mismatch { .. })
    ));
    assert!(starts(&server).is_empty(), "never started");
}

#[tokio::test]
async fn a_dropped_judge_stops_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let (server, model) = program(dir.path(), ANSWERING);
    let judge = Judge::serve(Launch::new(&server, model)).unwrap();
    soon(judge.ready()).await;
    assert_eq!(judge.starts(), 1);
    let endpoint = judge.state.borrow().ready.clone().unwrap();
    assert!(endpoint.healthy().await);
    drop(judge);
    // Killed as the task that watches it ends: gone after a few asks,
    // each a connection refused or answered.
    for _ in 0..10_000 {
        if !endpoint.healthy().await {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the server outlived its judge");
}
