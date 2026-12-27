//! A server that serves each app at an origin of its own.

use std::sync::Arc;

use hyper::Method;
use oleaph_shard::NamespaceId;
use oleaph_storage::Incoming;

use super::{Echo, MOUNTED, exchange, request, request_with, signer_of, soon};
use crate::Hosting;

/// The apps of [`Echo`], each served at `<app>.<namespace>.apps.example`.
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
    let [(namespace, call)] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    assert_eq!(*namespace, NamespaceId::new(7));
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
