//! A server that serves each app at an origin of its own.

use std::sync::Arc;

use hyper::Method;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    CDN_CACHE_CONTROL, DRAWN_BY, Digest, Edition, Incoming, Response, Shown, drawn_by,
};

use super::{Echo, MOUNTED, exchange, request, request_with, signer_of, site, soon};
use crate::Hosting;

/// The apps of [`Echo`], each served at `<app>.<space>.apps.example`.
pub(super) fn hosted() -> Arc<Echo> {
    let apps = Echo::default();
    apps.hosting
        .set("https://apps.example".parse().unwrap())
        .unwrap();
    Arc::new(apps)
}

/// A request of `method` to `target` at `host` with `body`, after which
/// the server closes the connection.
pub(super) fn at(host: &str, method: &str, target: &str, body: &str) -> Vec<u8> {
    format!(
        "{method} {target} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[test]
fn origins_say_how_browsers_reach_them() {
    for (origins, is_secure, port) in [
        ("https://apps.example", true, None),
        ("https://apps.example:8443", true, Some(8443)),
        ("http://apps.example:8080", false, Some(8080)),
    ] {
        let hosting: Hosting = origins.parse().unwrap();
        assert_eq!((hosting.is_secure(), hosting.port()), (is_secure, port));
    }
}

#[tokio::test]
async fn an_apps_origin_reaches_its_handler_mounted_at_the_root() {
    let apps = hosted();
    let response = exchange(
        &apps,
        &at("site.games.apps.example", "POST", "/notes/1?x=2", "hi"),
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 201 Created\r\n"),
        "{response}"
    );
    let calls = apps.calls.lock().unwrap().clone();
    let [(space, call)] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    assert_eq!(*space, SpaceId::new(7));
    let (_, target, told, body) = Incoming::try_from(call.args().concat().as_slice())
        .unwrap()
        .into_parts();
    assert_eq!(&*target, "/notes/1?x=2", "the whole path");
    assert_eq!(body, b"hi");
    let mounts: Vec<_> = told
        .iter()
        .filter(|(name, _)| &**name == MOUNTED)
        .map(|(_, value)| value.as_slice())
        .collect();
    assert_eq!(mounts, [b"/".as_slice()]);
}

#[tokio::test]
async fn versions_are_put_at_the_shared_origin_alone() {
    let apps = hosted();
    let shared = exchange(&apps, &request("POST", "/_publish/games/1", "")).await;
    assert!(shared.starts_with("HTTP/1.1 202 "), "{shared}");
    // The path is the app's own at its origin.
    let own = at("site.games.apps.example", "POST", "/_publish/games/1", "");
    let answered = exchange(&apps, &own).await;
    assert!(answered.starts_with("HTTP/1.1 201 "), "{answered}");
    let other = exchange(&apps, &request("POST", "/nowhere/1", "")).await;
    assert!(other.starts_with("HTTP/1.1 404 "), "{other}");
}

#[tokio::test]
async fn a_browser_at_the_shared_origin_goes_to_the_apps() {
    let apps = hosted();
    for method in ["GET", "HEAD"] {
        let response = exchange(&apps, &request(method, "/games/site/notes/1?x=2", "")).await;
        assert!(
            response.starts_with("HTTP/1.1 308 Permanent Redirect\r\n"),
            "{response}"
        );
        assert!(
            response.contains("location: https://site.games.apps.example/notes/1?x=2\r\n"),
            "{response}"
        );
    }
    assert!(apps.calls.lock().unwrap().is_empty(), "no call");
    let posted = exchange(&apps, &request("POST", "/games/site/notes", "hi")).await;
    assert!(
        posted.starts_with("HTTP/1.1 201 Created\r\n"),
        "a client's call is answered where it is asked: {posted}"
    );
    let unhosted = Arc::new(Echo::default());
    let served = exchange(&unhosted, &request("GET", "/games/site/notes", "")).await;
    assert!(
        served.starts_with("HTTP/1.1 201 Created\r\n"),
        "a server with no origins of apps serves them at its own: {served}"
    );
}

#[tokio::test]
async fn a_request_signed_for_one_host_is_no_others() {
    let apps = Arc::new(Echo::default());
    let (signer, _) = signer_of(1);
    let target = "/games/shop/buy";
    let headers = signer
        .headers((&Method::POST, "elsewhere", target), b"", soon())
        .unwrap();
    let refused = exchange(&apps, &request_with("POST", target, "", &headers)).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    let cased = signer
        .headers((&Method::POST, "X", target), b"", soon())
        .unwrap();
    let taken = exchange(&apps, &request_with("POST", target, "", &cased)).await;
    assert!(
        taken.starts_with("HTTP/1.1 200 OK\r\n"),
        "hosts are not case sensitive: {taken}"
    );
}

/// The version of `site` that is tried.
pub(super) fn tried() -> Shown {
    beside(b"tried")
}

/// The version of `site` whose body is `body`.
pub(super) fn beside(body: &[u8]) -> Shown {
    Shown::beside(site(), Edition::of(Digest::component(body)))
}

//= docs/apps.md#try-a-version-and-go-back
//# `GET`, `HEAD`, `OPTIONS` and `QUERY` are answered, any other method gets a
//# `403`, and no WebSocket opens.
#[tokio::test]
async fn a_version_tried_answers_at_an_origin_of_its_own_and_only_reads() {
    let apps = hosted();
    let host = format!("{}.games.apps.example", tried());
    // Asked twice, as a page kept would answer the second itself.
    for _ in 0..2 {
        let shown = exchange(&apps, &at(&host, "GET", "/notes/1", "")).await;
        assert!(shown.starts_with("HTTP/1.1 201 Created\r\n"), "{shown}");
        assert!(shown.contains("x-robots-tag: noindex\r\n"), "{shown}");
    }
    let calls = std::mem::take(&mut *apps.calls.lock().unwrap());
    let versions: Vec<_> = calls.iter().map(|(_, call)| call.shown()).collect();
    assert_eq!(versions, [Some(tried()), Some(tried())]);
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let refused = exchange(&apps, &at(&host, method, "/notes", "hi")).await;
        assert!(refused.starts_with("HTTP/1.1 403 "), "{method}: {refused}");
        assert!(refused.contains("x-robots-tag: noindex\r\n"), "{refused}");
    }
    assert!(apps.calls.lock().unwrap().is_empty(), "none calls");
    let running = exchange(&apps, &at("site.games.apps.example", "GET", "/", "")).await;
    assert!(!running.contains("x-robots-tag"), "{running}");
}

/// What the handler of `site` responds to a request for a page that the
/// server may keep.
pub(super) fn keepable(args: &[u8]) -> Option<Response> {
    let asked = args.windows(9).any(|part| part == b"/keepable");
    let headers = [
        (CDN_CACHE_CONTROL, "max-age=60".to_owned()),
        (DRAWN_BY, drawn_by(running())),
    ];
    let headers = headers.map(|(name, value)| (name.into(), value.into_bytes()));
    asked.then(|| Response::new(200, headers.into(), b"page".to_vec()))
}

/// The version of any app that runs.
pub(super) fn running() -> Digest {
    Digest::component(b"running")
}

#[tokio::test]
async fn pages_are_kept_of_the_version_that_runs_alone() {
    let apps = hosted();
    for (shown, kept) in [(Shown::from(site()), true), (tried(), false)] {
        let host = format!("{shown}.games.apps.example");
        let page = exchange(&apps, &at(&host, "GET", "/keepable", "")).await;
        assert!(page.ends_with("\r\n\r\npage"), "{page}");
        assert_eq!(page.contains("cache-status: oleaph"), kept, "{page}");
    }
}

#[tokio::test]
async fn a_version_tried_with_no_handler_is_not_found() {
    let apps = hosted();
    let edition = tried().edition().unwrap();
    let shop = Shown::beside("shop".parse().unwrap(), edition);
    let host = format!("{shop}.games.apps.example");
    let lost = exchange(&apps, &at(&host, "GET", "/games/shop/stock", "")).await;
    assert!(lost.starts_with("HTTP/1.1 404 "), "{lost}");
    assert!(apps.calls.lock().unwrap().is_empty(), "no call");
}

//= docs/apps.md#try-a-version-and-go-back
//# `GET`, `HEAD`, `OPTIONS` and `QUERY` are answered, any other method gets a
//# `403`, and no WebSocket opens.
#[tokio::test]
async fn a_version_tried_opens_no_websocket() {
    let apps = hosted();
    let shown = Shown::beside(super::socket::chat(), tried().edition().unwrap());
    let upgrade = format!(
        "GET / HTTP/1.1\r\nhost: {shown}.games.apps.example\r\nconnection: upgrade\r\n\
         upgrade: websocket\r\nsec-websocket-version: 13\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    let opening = exchange(&apps, upgrade.as_bytes());
    let refused = tokio::time::timeout(std::time::Duration::from_secs(5), opening).await;
    let refused = refused.unwrap_or_default();
    assert!(!refused.starts_with("HTTP/1.1 101"), "{refused}");
    assert!(apps.calls.lock().unwrap().is_empty(), "no call");
}
