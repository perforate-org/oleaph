use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http_body_util::BodyExt as _;
use hyper::header::{
    ACCEPT_ENCODING, ALLOW, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE,
    VARY,
};
use hyper::http::request::Parts;
use hyper::{Method, Request, StatusCode};
use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey};
use oleaph_doors::senders::{Act, Senders};
use oleaph_http::Signer;
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use serde::Serialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::answer::most;
use super::site::{Coding, File, Site};
use super::{
    Console, Folder, Invitation, LASTS, MOST_BODY, MOST_WORK, Measure, Measures, Unenrolled,
    Watched, record, serve,
};

/// The host the tests open the console at.
const HOST: &str = "localhost:7500";

/// The web app of the tests.
const FILES: &[File] = &[
    File::new(
        "app.1f.js",
        "text/javascript",
        &[(Coding::Brotli, b"brotli"), (Coding::Gzip, b"gzip")],
    ),
    File::new(
        "index.html",
        "text/html",
        &[(Coding::Gzip, b"packed"), (Coding::Plain, b"<html>")],
    ),
];

/// A node that says how often it was looked at.
#[derive(Debug, Default)]
struct Counted(AtomicU64);

#[derive(Serialize)]
struct Looks {
    looks: u64,
}

impl Watched for Counted {
    type Overview = Looks;

    fn overview(&self) -> Looks {
        let before = self.0.fetch_add(1, Ordering::Relaxed);
        Looks {
            looks: before.saturating_add(1),
        }
    }

    fn measures(&self) -> Measures {
        Measures::from([(7, Measure::new(3, 2, 1))])
    }

    type Apps = Vec<&'static str>;

    fn apps(&self, space: u64) -> Option<Self::Apps> {
        (space == 7).then(|| vec!["shop"])
    }

    type Labels = String;

    async fn labels(&self, by: &Principal, space: u64) -> Result<String, String> {
        let known = (space == 7).then(|| format!("what {by} sees"));
        known.ok_or_else(|| "there is no such space".to_owned())
    }

    type Question = String;
    type Found = String;

    async fn query(&self, by: &Principal, question: String) -> Result<String, String> {
        Ok(format!("{by} asks {question}"))
    }

    type Link = String;
    type Linked = String;

    async fn link(&self, link: String) -> Result<String, String> {
        let refused = link.strip_prefix("no ").map(str::to_owned);
        refused.map_or_else(|| Ok(format!("{link} is linked")), Err)
    }

    type Steer = String;
    type Steered = String;

    async fn steer(&self, steer: String) -> Result<String, String> {
        Ok(format!("{steer} is done"))
    }

    type Logs = (u64, Vec<(String, String)>);

    fn logs(&self, space: u64, options: Vec<(String, String)>) -> Option<Self::Logs> {
        let known = options.iter().all(|(name, _)| name == "text");
        known.then_some((space, options))
    }

    type Errand = String;
    type Ran = String;

    async fn github(&self, by: &Principal, errand: String) -> Result<String, String> {
        Ok(format!("{errand} for {by}"))
    }
}

/// A browser: a key of its own.
struct Browser(SigningKey);

impl Browser {
    fn new(seed: u8) -> Self {
        Self::with(Algorithm::MlDsa65, seed)
    }

    fn with(algorithm: Algorithm, seed: u8) -> Self {
        Self(SigningKey::from_seed(algorithm, [seed; 32]))
    }

    fn principal(&self) -> Principal {
        Principal::of(&self.0.verifying_key())
    }

    /// Its request to `path` with `body` at `now`, signed.
    fn asks(&self, method: Method, path: &str, body: &str, now: Deadline) -> Parts {
        let signer = Signer::new(Chain::direct(self.0.verifying_key()), self.0.clone());
        let expiry = now.after(Duration::from_secs(60));
        let headers = signer
            .headers((&method, HOST, path), body.as_bytes(), expiry)
            .unwrap();
        let mut parts = plain(method, path);
        parts.headers.extend(headers);
        parts
    }
}

/// A request to `path` that nobody signed.
fn plain(method: Method, path: &str) -> Parts {
    let request = Request::builder().method(method).uri(path);
    let request = request.header("host", HOST).body(()).unwrap();
    request.into_parts().0
}

/// A console whose node keeps its files in `dir`.
fn console(dir: &Path) -> Console<Counted> {
    Console {
        folder: Folder::of(dir),
        watched: Counted::default(),
        site: Site::of(FILES),
        minute: Mutex::default(),
    }
}

/// The status and the body of what `console` answers.
async fn answer(
    console: &Console<Counted>,
    parts: &Parts,
    body: &str,
    now: Deadline,
) -> (StatusCode, String) {
    let response = console.answer(parts, body.as_bytes(), now);
    let status = response.status();
    let told = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(told.to_vec()).unwrap())
}

const NOW: Deadline = Deadline::from_millis(1_798_000_000_000);

//= docs/browser.md#open-it
//# A link works once, within ten minutes.
#[tokio::test]
async fn a_browser_signs_in_with_a_link_and_then_with_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    let browser = Browser::new(1);
    let look = browser.asks(Method::GET, "/api/overview", "", NOW);
    let (status, why) = answer(&console, &look, "", NOW).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no operator yet");
    assert!(why.contains("oleaph console"), "says what to do: {why}");

    let secret = console.folder.invite(NOW).unwrap().to_string();
    let enrol = browser.asks(Method::POST, "/api/operators", &secret, NOW);
    let enrolled = answer(&console, &enrol, &secret, NOW).await;
    let principal = format!("{{\"principal\":\"{}\"}}", browser.principal());
    assert_eq!(enrolled, (StatusCode::OK, principal));
    assert_eq!(
        answer(&console, &enrol, &secret, NOW).await.0,
        StatusCode::OK,
        "asked again, it is one already"
    );

    let looked = answer(&console, &look, "", NOW).await;
    assert_eq!(looked, (StatusCode::OK, "{\"looks\":1}".to_owned()));

    let other = Browser::new(2);
    let late = other.asks(Method::POST, "/api/operators", &secret, NOW);
    let (refused, reason) = answer(&console, &late, &secret, NOW).await;
    assert_eq!(refused, StatusCode::FORBIDDEN, "a link is good once");
    assert!(reason.contains("was used"), "{reason}");
    assert!(failures() > 0, "it goes on record");
    assert_eq!(console.watched.0.load(Ordering::Relaxed), 1);
}

/// How often this process saw one fail to prove who it is, by now.
fn failures() -> u64 {
    Senders::here().tally(Act::Failure).all()
}

#[tokio::test]
async fn nothing_but_a_page_is_told_to_who_did_not_sign() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    let secret = console.folder.invite(NOW).unwrap();
    let unsigned = plain(Method::GET, "/api/overview");
    assert_eq!(
        answer(&console, &unsigned, "", NOW).await.0,
        StatusCode::UNAUTHORIZED
    );
    let enrol = plain(Method::POST, "/api/operators");
    assert_eq!(
        answer(&console, &enrol, &secret.to_string(), NOW).await.0,
        StatusCode::UNAUTHORIZED
    );

    let browser = Browser::new(1);
    console
        .folder
        .enrol(&browser.principal(), &secret, NOW)
        .unwrap();
    let look = browser.asks(Method::GET, "/api/overview", "", NOW);
    assert_eq!(
        answer(&console, &look, "more", NOW).await.0,
        StatusCode::UNAUTHORIZED,
        "another body"
    );
    assert!(failures() > 0, "it goes on record");
    let late = NOW.after(Duration::from_secs(61));
    assert_eq!(
        answer(&console, &look, "", late).await.0,
        StatusCode::UNAUTHORIZED,
        "it expired"
    );
    let classical = Browser::with(Algorithm::Ed25519, 1);
    let weak = classical.asks(Method::GET, "/api/overview", "", NOW);
    assert_eq!(
        answer(&console, &weak, "", NOW).await.0,
        StatusCode::UNAUTHORIZED,
        "a quantum computer signs so"
    );

    let host = plain(Method::GET, "/.well-known/oleaph-host");
    let host = answer(&console, &host, "", NOW).await;
    assert_eq!(host, (StatusCode::OK, String::new()), "its own");
    let page = console.answer(&plain(Method::GET, "/"), b"", NOW);
    assert_eq!(page.status(), StatusCode::OK);
    let policy = page.headers().get(CONTENT_SECURITY_POLICY).unwrap();
    assert!(policy.to_str().unwrap().starts_with("default-src 'none'"));
    let head = console.answer(&plain(Method::HEAD, "/"), b"", NOW);
    assert_eq!(head.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_browser_gets_the_smallest_copy_it_takes_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    for (path, taken, coding, body) in [
        ("/", "", None, "<html>"),
        ("/", "br", None, "<html>"),
        ("/", "br, gzip", Some("gzip"), "packed"),
        ("/index.html", "gzip;q=0", None, "<html>"),
        (
            "/app.1f.js",
            "gzip, deflate, br, zstd",
            Some("br"),
            "brotli",
        ),
        ("/app.1f.js", "br;q=0, GZIP;q=0.5", Some("gzip"), "gzip"),
    ] {
        let mut parts = plain(Method::GET, path);
        parts
            .headers
            .extend([(ACCEPT_ENCODING, taken.parse().unwrap())]);
        let response = console.answer(&parts, b"", NOW);
        assert_eq!(response.status(), StatusCode::OK, "{path} {taken}");
        let headers = response.headers();
        assert_eq!(headers.get(VARY).unwrap(), "accept-encoding");
        let is_named_by_content = path.starts_with("/app.");
        let kind = if is_named_by_content {
            "text/javascript"
        } else {
            "text/html"
        };
        assert_eq!(headers.get(CONTENT_TYPE).unwrap(), kind, "{path}");
        let named = headers.get(CONTENT_ENCODING).map(|it| it.to_str().unwrap());
        assert_eq!(named, coding, "{path} {taken}");
        let kept = headers.get(CACHE_CONTROL).unwrap().to_str().unwrap();
        assert_eq!(kept.contains("immutable"), is_named_by_content, "{path}");
        let told = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(told, body, "{path} {taken}");
    }
    let packed = console.answer(&plain(Method::GET, "/app.1f.js"), b"", NOW);
    assert_eq!(packed.status(), StatusCode::NOT_ACCEPTABLE);
}

#[tokio::test]
async fn a_node_built_without_the_web_app_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let console = Console {
        site: Site::of(&[]),
        ..console(dir.path())
    };
    let (status, page) = answer(&console, &plain(Method::GET, "/"), "", NOW).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("without the web app"), "{page}");
}

#[tokio::test]
async fn a_request_for_what_is_not_there_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    for path in ["/api/", "/api/none", "/api/apps/shop", "/none"] {
        assert_eq!(
            answer(&console, &plain(Method::GET, path), "", NOW).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    for (method, path, allowed) in [
        (Method::GET, "/api/operators", "POST"),
        (Method::HEAD, "/api/operators", "POST"),
        (Method::POST, "/api/overview", "GET"),
        (Method::POST, "/api/history/7", "GET"),
        (Method::POST, "/api/apps/7", "GET"),
        (Method::GET, "/api/links", "POST"),
        (Method::GET, "/api/rollouts", "POST"),
        (Method::GET, "/api/github", "POST"),
        (Method::POST, "/", "GET"),
    ] {
        let refusal = console.answer(&plain(method, path), b"", NOW);
        assert_eq!(refusal.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(refusal.headers().get(ALLOW).unwrap(), allowed, "{path}");
    }
    let browser = Browser::new(1);
    let enrol = browser.asks(Method::POST, "/api/operators", "no secret", NOW);
    assert_eq!(
        answer(&console, &enrol, "no secret", NOW).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn a_directory_that_fails_is_told_of() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    let secret = console.folder.invite(NOW).unwrap();
    // A file where the folder of operators would be.
    fs::write(dir.path().join("console").join("operators"), "").unwrap();
    let browser = Browser::new(1);
    let enrol = browser.asks(Method::POST, "/api/operators", &secret.to_string(), NOW);
    let (status, why) = answer(&console, &enrol, &secret.to_string(), NOW).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{why}");
}

//= docs/browser.md#open-it
//# A link works once, within ten minutes.
#[test]
fn an_invitation_lasts_ten_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::of(dir.path());
    let [one, other] = [1, 2].map(|seed| Browser::new(seed).principal());
    let first = folder.invite(NOW).unwrap();
    let second = folder.invite(NOW).unwrap();
    let last = NOW.after(Duration::from_secs(10 * 60));
    folder.enrol(&one, &first, last).unwrap();
    assert!(folder.includes(&one).unwrap(), "good to the last moment");
    let late = last.after(Duration::from_millis(1));
    let unknown: Invitation = "A".repeat(43).parse().unwrap();
    for (invitation, moment) in [(&second, late), (&second, NOW), (&unknown, NOW)] {
        let refused = folder.enrol(&other, invitation, moment);
        assert!(matches!(refused, Err(Unenrolled::Spent)), "{refused:?}");
    }
    assert!(!folder.includes(&other).unwrap(), "no operator");
}

#[test]
fn a_new_invitation_has_those_that_expired_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::of(dir.path());
    let kept = || fs::read_dir(dir.path().join("console/invitations")).unwrap();
    let _first = folder.invite(NOW).unwrap();
    let _second = folder.invite(NOW.after(LASTS)).unwrap();
    assert_eq!(kept().count(), 2, "the first is still good");
    let late = NOW.after(LASTS).after(Duration::from_millis(1));
    let _third = folder.invite(late).unwrap();
    assert_eq!(kept().count(), 2, "the first is gone");
}

//= docs/browser.md#who-can-sign-in
//# Remove the file to shut the browser out at once.
#[test]
fn an_operator_whose_file_is_removed_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::of(dir.path());
    let principal = Browser::new(1).principal();
    let invitation = folder.invite(NOW).unwrap();
    folder.enrol(&principal, &invitation, NOW).unwrap();
    let operators = dir.path().join("console/operators");
    let file = operators.join(principal.to_string());
    assert_eq!(fs::read_to_string(&file).unwrap(), "1798000000000", "since");
    fs::remove_file(file).unwrap();
    assert!(!folder.includes(&principal).unwrap());
}

#[test]
fn a_folder_says_where_the_console_listens() {
    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::of(dir.path());
    assert_eq!(folder.address().unwrap(), None, "it never did");
    for addr in ["127.0.0.1:7500", "[::1]:7501"] {
        let addr = addr.parse().unwrap();
        folder.listens_at(addr).unwrap();
        assert_eq!(folder.address().unwrap(), Some(addr));
    }
    fs::write(dir.path().join("console/address"), "nowhere").unwrap();
    assert_eq!(folder.address().unwrap_err().kind(), io::ErrorKind::Other);
}

#[tokio::test]
async fn a_console_is_served_over_tcp() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = tokio::spawn(serve(listener, Folder::of(dir.path()), Counted::default()));
    let ask = async |head: &str, body: &[u8]| {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let length = body.len();
        let head = format!(
            "{head}\r\nhost: {HOST}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        let mut said = String::new();
        let _bytes = stream.read_to_string(&mut said).await.unwrap();
        said
    };
    let page = ask("GET / HTTP/1.1", b"").await;
    assert!(page.starts_with("HTTP/1.1 200 "), "{page}");
    assert!(page.contains("Oleaph console"), "{page}");
    let whole = ask("POST /api/operators HTTP/1.1", &[b'a'; MOST_BODY]).await;
    assert!(whole.starts_with("HTTP/1.1 401 "), "{whole}");
    let long = ask("POST /api/operators HTTP/1.1", &[b'a'; MOST_BODY + 1]).await;
    assert!(long.starts_with("HTTP/1.1 413 "), "{long}");
    serving.abort();
}

#[test]
fn only_what_names_some_work_is_long() {
    for path in ["/", "/api/operators", "/api/overview", "/api/none"] {
        assert_eq!(most(path), MOST_BODY, "{path}");
    }
    for path in ["/api/queries", "/api/links", "/api/rollouts", "/api/github"] {
        assert_eq!(most(path), MOST_WORK, "{path}");
    }
}

#[tokio::test]
async fn an_operator_reads_the_apps_of_a_space() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    let asked = |browser: &Browser, path| browser.asks(Method::GET, path, "", NOW);
    let stranger = asked(&Browser::new(2), "/api/apps/7");
    let refused = answer(&console, &stranger, "", NOW).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let browser = operator(&console);
    let told = answer(&console, &asked(&browser, "/api/apps/7"), "", NOW).await;
    assert_eq!(told, (StatusCode::OK, r#"["shop"]"#.to_owned()));
    let none = answer(&console, &asked(&browser, "/api/apps/8"), "", NOW).await;
    assert_eq!(none.0, StatusCode::NOT_FOUND);
}

/// What `console` answers when `browser` posts `body` to `path`.
async fn posts(
    console: &Arc<Console<Counted>>,
    browser: &Browser,
    (path, body): (&str, &'static str),
) -> (StatusCode, String) {
    waits(console, browser, (Method::POST, path, body)).await
}

/// What `console` answers when `browser` asks for what the console itself waits
/// for.
async fn waits(
    console: &Arc<Console<Counted>>,
    browser: &Browser,
    (method, path, body): (Method, &str, &'static str),
) -> (StatusCode, String) {
    let parts = browser.asks(method, path, body, NOW);
    let console = Arc::clone(console);
    let answered = move || console.answer(&parts, body.as_bytes(), NOW);
    let response = tokio::task::spawn_blocking(answered).await.unwrap();
    let status = response.status();
    let told = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(told.to_vec()).unwrap())
}

//= docs/browser.md#who-can-sign-in
//# An operator can link a repository to any app
#[tokio::test]
async fn an_operator_links_a_repository_and_nobody_else() {
    let dir = tempfile::tempdir().unwrap();
    let console = Arc::new(console(dir.path()));
    let stranger = posts(&console, &Browser::new(2), ("/api/links", r#""shop""#)).await;
    assert_eq!(stranger.0, StatusCode::FORBIDDEN);
    let browser = operator(&console);
    let linked = posts(&console, &browser, ("/api/links", r#""shop""#)).await;
    assert_eq!(linked, (StatusCode::OK, r#""shop is linked""#.to_owned()));
    let refused = posts(&console, &browser, ("/api/links", r#""no such branch""#)).await;
    let why = r#"{"error":"such branch"}"#.to_owned();
    assert_eq!(refused, (StatusCode::UNPROCESSABLE_ENTITY, why));
    let illegible = posts(&console, &browser, ("/api/links", "shop")).await;
    assert_eq!(illegible.0, StatusCode::UNPROCESSABLE_ENTITY);
}

//= docs/browser.md#who-can-sign-in
//# An operator can move a new version of an app on to more people, or take it
//# back.
#[tokio::test]
async fn an_operator_steers_a_version_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let console = Arc::new(console(dir.path()));
    let hold = ("/api/rollouts", r#""hold""#);
    let stranger = posts(&console, &Browser::new(2), hold).await;
    assert_eq!(stranger.0, StatusCode::FORBIDDEN);
    let done = posts(&console, &operator(&console), hold).await;
    assert_eq!(done, (StatusCode::OK, r#""hold is done""#.to_owned()));
}

#[tokio::test]
async fn an_operator_asks_a_graph_and_nobody_else() {
    let dir = tempfile::tempdir().unwrap();
    let console = Arc::new(console(dir.path()));
    let asks = [
        (Method::GET, "/api/labels/7", ""),
        (Method::POST, "/api/queries", r#""who""#),
    ];
    for ask in asks.clone() {
        let stranger = waits(&console, &Browser::new(2), ask).await;
        assert_eq!(stranger.0, StatusCode::FORBIDDEN);
    }
    let browser = operator(&console);
    let who = browser.principal();
    let told = [
        format!("\"what {who} sees\""),
        format!("\"{who} asks who\""),
    ];
    for (ask, body) in asks.into_iter().zip(told) {
        let answered = waits(&console, &browser, ask).await;
        assert_eq!(answered, (StatusCode::OK, body));
    }
    let other = waits(&console, &browser, (Method::GET, "/api/labels/8", "")).await;
    let why = r#"{"error":"there is no such space"}"#.to_owned();
    assert_eq!(other, (StatusCode::UNPROCESSABLE_ENTITY, why));
    let nameless = waits(&console, &browser, (Method::GET, "/api/labels/x", "")).await;
    assert_eq!(nameless.0, StatusCode::NOT_FOUND);
}

/// An operator's browser on the console of a node.
fn operator(console: &Console<Counted>) -> Browser {
    let browser = Browser::new(1);
    let invitation = console.folder.invite(NOW).unwrap();
    let enrolled = console.folder.enrol(&browser.principal(), &invitation, NOW);
    enrolled.unwrap();
    browser
}

#[tokio::test(start_paused = true)]
async fn an_operator_reads_what_a_node_served_each_minute() {
    let dir = tempfile::tempdir().unwrap();
    let console = Arc::new(console(dir.path()));
    let browser = operator(&console);
    let looked = AtomicU64::new(0);
    let clock = move || {
        let looks = looked.fetch_add(1, Ordering::Relaxed);
        NOW.after(Duration::from_secs(30 * looks))
    };
    let recording = tokio::spawn(record(Arc::clone(&console), Duration::from_secs(30), clock));
    let later = NOW.after(Duration::from_secs(300));
    let asked = browser.asks(Method::GET, "/api/history/7", "", later);
    let mut seen = Vec::new();
    let two = loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (status, track) = answer(&console, &asked, "", later).await;
        assert_eq!(status, StatusCode::OK);
        seen.push(track.contains("\"reads\":[3]"));
        if track.contains("[3,3]") {
            break track;
        }
    };
    recording.abort();
    assert!(seen.contains(&true), "the first minute is told as it goes");
    let first = NOW.millis().next_multiple_of(60_000).saturating_sub(60_000);
    let second = first.saturating_add(60_000);
    let expected =
        format!("{{\"at\":[{first},{second}],\"reads\":[3,3],\"writes\":[2,2],\"bytes\":[1,1]}}");
    assert_eq!(two, expected);

    let other = browser.asks(Method::GET, "/api/history/8", "", NOW);
    let (_, none) = answer(&console, &other, "", NOW).await;
    assert!(none.starts_with("{\"at\":[]"), "{none}");
    let stranger = Browser::new(2).asks(Method::GET, "/api/history/7", "", NOW);
    let refused = answer(&console, &stranger, "", NOW).await.0;
    assert_eq!(refused, StatusCode::FORBIDDEN);
    let nameless = browser.asks(Method::GET, "/api/history/x", "", NOW);
    let unknown = answer(&console, &nameless, "", NOW).await.0;
    assert_eq!(unknown, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_operator_reads_what_the_apps_of_a_space_logged() {
    let dir = tempfile::tempdir().unwrap();
    let console = console(dir.path());
    let browser = operator(&console);
    let asks = |path: &str| browser.asks(Method::GET, path, "", NOW);
    let (status, told) = answer(&console, &asks("/api/logs/7?text=a+b%3D%C3%A9"), "", NOW).await;
    assert_eq!(
        (status, told.as_str()),
        (StatusCode::OK, r#"[7,[["text","a b=é"]]]"#)
    );
    let (_, all) = answer(&console, &asks("/api/logs/8"), "", NOW).await;
    assert_eq!(all, "[8,[]]");
    for (path, expected) in [
        ("/api/logs/7?loud=1", StatusCode::BAD_REQUEST),
        ("/api/logs/x", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(answer(&console, &asks(path), "", NOW).await.0, expected);
    }
    let stranger = Browser::new(2).asks(Method::GET, "/api/logs/7", "", NOW);
    let refused = answer(&console, &stranger, "", NOW).await.0;
    assert_eq!(refused, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_errand_at_github_is_done_for_the_operator_who_asks() {
    let dir = tempfile::tempdir().unwrap();
    let console = Arc::new(console(dir.path()));
    let errand = ("/api/github", r#""list""#);
    let stranger = posts(&console, &Browser::new(2), errand).await;
    assert_eq!(stranger.0, StatusCode::FORBIDDEN);
    let browser = operator(&console);
    let ran = posts(&console, &browser, errand).await;
    let told = format!(r#""list for {}""#, browser.principal());
    assert_eq!(ran, (StatusCode::OK, told));
}
