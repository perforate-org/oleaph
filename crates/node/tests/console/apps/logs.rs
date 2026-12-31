//! What an app logged, as those who look after it read it.

use std::fs::{self, File};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;

use flate2::read::GzDecoder;

use super::{WEB_GUEST, committee_of_one, controlled_from, http, http_until, on_ledger};
use crate::{ANSWER_TIMEOUT, OLEAPH, ask_for, key_of, once};

//= docs/apps.md#read-its-logs
//# `oleaph logs` asks every node, as a controller of the space
//= docs/apps.md#read-its-logs
//# `--request <number>` shows what was logged for it.
#[test]
fn a_controller_reads_what_an_app_logged_for_a_request() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let client_key = key_of(afar.path());
    let afar = afar.path().to_str().unwrap();
    let joins = ["site", "--dir", afar, "--peer", &peer];
    let looks = |options: &[&str]| once("logs", &[joins.as_slice(), options].concat());
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let none = console.ask("logs default site", 1);
    assert_eq!(none, "ok: site logged nothing like that");
    let hello = (web.as_str(), "GET", "/default/site/");
    drop(http_until(&mut console, hello, "HTTP/1.1 200 "));
    let numbered = |target: &str| {
        let failed = http(&web, "GET", target, "");
        assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
        let told = failed
            .lines()
            .find_map(|line| line.strip_prefix("oleaph-request: "));
        told.unwrap_or_else(|| panic!("a number: {failed}"))
            .to_owned()
    };
    let first = numbered("/default/site/panic?of=it");
    let second = numbered("/default/site/panic");
    assert_ne!(first, second, "each has its own");

    let (served, barred) = looks(&[]);
    assert!(!served, "no controller yet: {barred}");
    assert!(barred.contains("no controller of default"), "{barred}");
    let unasked = || once("statements", &joins[1..]);
    let (is_told, why) = unasked();
    assert!(!is_told, "nor of what it was asked: {why}");
    assert!(why.contains("no controller of default"), "{why}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &format!("ok: sp0 cft's controllers are {client_key}"),
    ));
    let (looked, shown) = looks(&["--since", "1h"]);
    assert!(looked, "{shown}");
    let at = |number: &str| shown.find(&format!(" request {number} shard 1 "));
    assert!(at(&first).is_some() && at(&first) < at(&second), "{shown}");
    assert!(shown.contains(" http /panic failed "), "{shown}");
    assert!(!shown.contains("of=it"), "a query is not kept: {shown}");
    assert!(shown.contains("\n    error  thread "), "{shown}");
    assert!(shown.contains("ms on n1\n"), "{shown}");

    let (_, one) = looks(&["--request", &second]);
    assert!(one.contains(&second) && !one.contains(&first), "{one}");
    let (_, last) = looks(&["--last", "1"]);
    assert!(last.contains(&second) && !last.contains(&first), "{last}");
    let nothing = "ok: the space was asked nothing like that";
    assert_eq!(unasked(), (true, nothing.to_owned()));
    let none_like_it = looks(&["--text", "nothing like it"]);
    assert_eq!(none_like_it, (true, String::new()));
    let none_since = looks(&["--since", "0s"]);
    assert_eq!(none_since, (true, String::new()));

    // Its operator reads the same at the console, and the number of a failure.
    let lines = one.lines().count();
    let told = console.ask(&format!("logs default site --request {second}"), lines);
    assert_eq!(told.trim_end(), one.trim_end());
    let failures = console.ask("errors default site", 5);
    assert!(
        failures.contains(&format!(" ago, request {second}")),
        "{failures}"
    );
}

/// The text of each file in `dir`, and in what is in it, by its path there.
pub(in super::super) fn files(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if path.is_dir() {
            let within = files(&path).into_iter();
            found.extend(within.map(|(file, text)| (format!("{name}/{file}"), text)));
            continue;
        }
        let mut text = String::new();
        let mut zipped = GzDecoder::new(File::open(path).unwrap());
        let _read = zipped.read_to_string(&mut text).unwrap();
        found.push((name, text));
    }
    found
}

//= docs/apps.md#send-the-logs-elsewhere
//# goes on from there when it starts again.
#[test]
fn a_controller_sends_what_a_space_logged_on() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let elsewhere = tempfile::tempdir().unwrap();
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let client_key = key_of(afar.path());
    let (places, kept) = (
        elsewhere.path().join("places"),
        elsewhere.path().join("kept"),
    );
    fs::write(&places, format!("archive {}\n", kept.display())).unwrap();
    let joins = ["--dir", afar.path().to_str().unwrap(), "--peer", &peer];
    let sends = |told: &[&str]| {
        let places = [places.to_str().unwrap(), "--once"];
        once("forward", &[&places, told, &joins].concat())
    };
    drop(ask_for(
        &mut console,
        &format!("install default site {WEB_GUEST}"),
        1,
        "ok: default's shards install it",
    ));
    let hello = (web.as_str(), "GET", "/default/site/");
    drop(http_until(&mut console, hello, "HTTP/1.1 200 "));
    let failed = http(&web, "GET", "/default/site/panic", "");
    let number = failed
        .lines()
        .find_map(|line| line.strip_prefix("oleaph-request: "));
    let number = number.unwrap_or_else(|| panic!("a number: {failed}"));

    let (sent, why) = sends(&[]);
    assert!(!sent, "no controller yet: {why}");
    assert!(why.contains("no controller of default"), "{why}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &format!("ok: sp0 cft's controllers are {client_key}"),
    ));
    let (none_sent, none) = sends(&["@database"]);
    assert!(none_sent, "{none}");
    assert!(none.contains("archive: sent 0 calls"), "{none}");
    assert!(!kept.exists());
    let (all_sent, told) = sends(&[]);
    assert!(all_sent, "{told}");
    let there = files(&kept);
    let [(name, text)] = there.as_slice() else {
        panic!("{there:?}");
    };
    assert!(name.starts_with("default/20"), "{name}");
    assert!(name.ends_with(".jsonl.gz"), "{name}");
    let trace = number.replace('-', "");
    assert!(text.contains(&format!("\"traceId\":\"{trace}\"")), "{text}");
    for said in [
        r#"{"key":"service.name","value":{"stringValue":"site"}}"#,
        r#"{"key":"url.path","value":{"stringValue":"/panic"}}"#,
        r#""severityText":"ERROR""#,
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    // It is told of once, and what comes next in a file of its own.
    let (again_sent, again) = sends(&[]);
    assert!(again_sent, "{again}");
    assert!(again.contains("archive: sent 0 calls"), "{again}");
    drop(http(&web, "GET", "/default/site/panic", ""));
    assert!(sends(&[]).1.contains("archive: sent 1 calls"));
    assert_eq!(files(&kept).len(), 2);
}

/// A program that runs until this is gone.
pub(in super::super) struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ended = self.0.kill();
        let _status = self.0.wait();
    }
}

/// What the next request to `listener` says, once it was answered with
/// `status`.
pub(in super::super) fn sent_to(listener: &TcpListener, status: &'static str) -> (String, String) {
    let listener = listener.try_clone().unwrap();
    let (says, said) = channel();
    let _answering = thread::spawn(move || says.send(answered(&listener, status)));
    said.recv_timeout(ANSWER_TIMEOUT).unwrap()
}

/// The same, however long it takes.
fn answered(listener: &TcpListener, status: &str) -> (String, String) {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let lines = reader.by_ref().lines().map(Result::unwrap);
    let head: Vec<String> = lines
        .take_while(|line| !line.is_empty())
        .map(|line| line.to_ascii_lowercase())
        .collect();
    let mut lengths = head
        .iter()
        .filter_map(|line| line.strip_prefix("content-length: "));
    let mut body = vec![0; lengths.next().unwrap().parse().unwrap()];
    reader.read_exact(&mut body).unwrap();
    let answer = format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n");
    stream.write_all(answer.as_bytes()).unwrap();
    let mut text = String::new();
    let _read = GzDecoder::new(&*body).read_to_string(&mut text).unwrap();
    (head.join("\n"), text)
}

//= docs/apps.md#send-the-logs-elsewhere
//# A service is sent what is new at once.
#[test]
fn a_collector_is_sent_what_comes_as_it_does() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let client_key = key_of(afar.path());
    for (line, answer) in [
        (
            format!("controllers default {client_key}"),
            format!("ok: sp0 cft's controllers are {client_key}"),
        ),
        (
            format!("install default site {WEB_GUEST}"),
            "ok: default's shards install it".to_owned(),
        ),
    ] {
        drop(ask_for(&mut console, &line, 1, &answer));
    }
    let hello = (web.as_str(), "GET", "/default/site/");
    drop(http_until(&mut console, hello, "HTTP/1.1 200 "));
    let fails = || {
        let failed = http(&web, "GET", "/default/site/panic", "");
        let mut lines = failed.lines();
        let number = lines.find_map(|line| line.strip_prefix("oleaph-request: "));
        number
            .unwrap_or_else(|| panic!("a number: {failed}"))
            .replace('-', "")
    };
    let first = fails();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (places, headers) = (afar.path().join("places"), afar.path().join("headers"));
    fs::write(&headers, "X-Key: mine\n").unwrap();
    let place = format!("seen otlp+http://{address}/v1/logs {}", headers.display());
    fs::write(&places, place).unwrap();
    let sends = Command::new(OLEAPH)
        .args(["forward", places.to_str().unwrap(), "site", "--dir"])
        .args([afar.path().to_str().unwrap(), "--peer", &peer])
        .stderr(Stdio::piped())
        .spawn();
    let mut sends = Running(sends.unwrap());
    // One that is not taken comes again.
    let (_, refused) = sent_to(&listener, "401 Unauthorized");
    let (head, taken) = sent_to(&listener, "200 OK");
    assert!(head.starts_with("post /v1/logs "), "{head}");
    assert!(head.contains("\nx-key: mine"), "{head}");
    assert_eq!(refused, taken);
    assert!(taken.contains(&first), "{taken}");
    let second = fails();
    let (_, next) = sent_to(&listener, "200 OK");
    assert!(next.contains(&second) && !next.contains(&first), "{next}");
    sends.0.kill().unwrap();
    let mut told = String::new();
    let mut stderr = sends.0.stderr.take().unwrap();
    let _read = stderr.read_to_string(&mut told).unwrap();
    assert!(told.contains("oleaph: seen: it answered 401 "), "{told}");
}

//= docs/apps.md#read-its-logs
//# `oleaph logs` asks every node, as a controller of the space
#[test]
fn an_operator_reads_what_happened_to_the_node() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, _, peer) = controlled_from(dir.path(), afar.path());
    let starts = console.ask("logs @node --text starts --last 1", 1);
    assert!(starts.contains(" node info  oleaph "), "{starts}");
    assert!(starts.contains(" --found"), "{starts}");
    let refused = console.ask("logs default @node", 1);
    assert!(refused.starts_with("commands:"), "of no space: {refused}");
    // One who controls a space has no say over its nodes.
    let client_key = key_of(afar.path());
    let expected = format!("ok: sp0 cft's controllers are {client_key}");
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        &expected,
    ));
    let afar = afar.path().to_str().unwrap();
    let (is_told, why) = once("logs", &["@node", "--dir", afar, "--peer", &peer]);
    assert!(!is_told, "{why}");
}

#[test]
fn only_a_controller_of_a_bft_space_reads_what_its_apps_logged() {
    let (dir, ours) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let stranger = tempfile::tempdir().unwrap();
    let keys = (ours.path(), stranger.path());
    let (console, web, charter) = committee_of_one(dir.path(), keys);
    let joins = ("apps", ours.path(), charter.as_str());
    let (installed, told) = on_ledger(joins, &["install", "web", WEB_GUEST]);
    assert!(installed, "{told}");
    let failed = http(&web, "GET", "/ledger/web/panic", "");
    assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
    let looks = |who: &Path| {
        let who = who.to_str().unwrap();
        let given = ["--dir", who, "--charter", &charter, "--space", "ledger"];
        once("logs", &[["web"].as_slice(), &given].concat())
    };
    let (looked, shown) = looks(ours.path());
    assert!(looked && shown.contains(" http /panic failed "), "{shown}");
    let (heard, barred) = looks(stranger.path());
    assert!(!heard, "{barred}");
    assert!(barred.contains("no controller of ledger"), "{barred}");
    assert!(console.quit().is_empty(), "nothing more");
}
