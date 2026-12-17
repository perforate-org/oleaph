use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_infer::{Digest, LoadError, ModelFile};

use super::{Judge, Launch, Readiness};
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
fn program(dir: &Path, script: &str) -> (PathBuf, ModelFile) {
    let path = dir.join("server");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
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

/// Waits, up to a while, for `ready` to hold.
async fn until(mut ready: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not in time");
}

#[tokio::test]
async fn a_judge_answers_once_its_server_has_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let (server, model) = program(dir.path(), ANSWERING);
    let judge = Judge::serve(Launch::new(&server, model)).unwrap();
    let texts = ["green tea", "black tea"];
    let passages: Vec<Passage<'_>> = texts.iter().map(|text| Passage::new(None, text)).collect();
    until(|| judge.readiness() == Readiness::Ready).await;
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
    until(|| starts(&server).len() >= 2).await;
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
    until(|| judge.readiness() == Readiness::Ready).await;
    let endpoint = judge.ready.borrow().clone().unwrap();
    drop(judge);
    for _ in 0..200 {
        if !endpoint.healthy().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the server still answers");
}
