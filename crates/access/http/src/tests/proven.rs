//! Signed requests to a space that believes only their callers, and
//! what headers a signature covers.

use std::sync::Arc;

use hyper::Method;
use hyper::header::{HeaderMap, HeaderValue};
use oleaph_crypto::Trust;
use oleaph_storage::{Call, Caller, Deadline, Face, Incoming};
use oleaph_web::vouched;

use super::{Echo, NOW, exchange, request_with, signer_of, soon};
use crate::Witness;

/// The apps of [`Echo`], whose space believes only callers.
fn doubting() -> Arc<Echo> {
    let apps = Echo::default();
    apps.witness.set(Witness::Caller).unwrap();
    Arc::new(apps)
}

/// The one call `apps` were asked for.
fn only(apps: &Echo) -> Call {
    let calls = apps.calls.lock().unwrap().clone();
    let [(_, call)] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    call.clone()
}

/// The request's headers, whose signature covers its type, and one more.
fn headed(target: &str, body: &[u8]) -> HeaderMap {
    let mut covered = HeaderMap::new();
    drop(covered.insert("content-type", HeaderValue::from_static("text/plain")));
    assert!(!covered.append("x-tag", HeaderValue::from_static("a")));
    assert!(covered.append("x-tag", HeaderValue::from_static("b")));
    let (signer, _) = signer_of(1);
    let mut headers = signer
        .covering(&covered, (&Method::POST, "x", target), body, soon())
        .unwrap();
    headers.extend(covered);
    drop(headers.insert("x-unsigned", HeaderValue::from_static("1")));
    headers
}

#[tokio::test]
async fn a_space_that_believes_only_callers_is_handed_their_requests() {
    let (_, signer) = signer_of(1);
    for (target, face) in [
        ("/games/shop/buy?arg=7", Face::Procedures),
        ("/games/site/notes", Face::Handler),
    ] {
        let apps = doubting();
        let request = request_with("POST", target, "hi", &headed(target, b"hi"));
        let response = exchange(&apps, &request).await;
        assert!(response.starts_with("HTTP/1.1 20"), "{response}");
        let call = only(&apps);
        assert_eq!(call.caller(), Caller::Principal(signer));
        let trust = Trust::keys_only();
        let told = vouched(&call, ("games", face), (Deadline::from_millis(NOW), &trust));
        assert_eq!(told, Ok(()), "{target}");
    }
}

//= docs/apps.md#who-calls
//# The app sees only the headers that the signature covers.
#[tokio::test]
async fn a_handler_there_sees_the_headers_the_signature_covers_alone() {
    let target = "/games/site/notes";
    let request = request_with("POST", target, "", &headed(target, b""));
    let shown = async |apps: Arc<Echo>| {
        let _response = exchange(&apps, &request).await;
        let args = only(&apps).args().concat();
        let (_, _, headers, _) = Incoming::try_from(args.as_slice()).unwrap().into_parts();
        let names: Vec<String> = headers.iter().map(|(name, _)| name.to_string()).collect();
        names
    };
    assert_eq!(
        shown(doubting()).await,
        [
            "content-type",
            "x-tag",
            "x-tag",
            "host",
            "x-forwarded-prefix"
        ]
    );
    let all = shown(Arc::new(Echo::default())).await;
    assert!(all.contains(&"x-unsigned".to_owned()), "{all:?}");
}

#[tokio::test]
async fn a_request_there_is_no_other_app_s() {
    let (signer, _) = signer_of(1);
    let target = "/games/shop/buy";
    let line = (&Method::POST, "site.games.example", target);
    let headers = signer.headers(line, b"", soon()).unwrap();
    let request = String::from_utf8(request_with("POST", target, "", &headers)).unwrap();
    let request = request.replace("host: x\r\n", "host: site.games.example\r\n");
    let apps = doubting();
    let response = exchange(&apps, request.as_bytes()).await;
    assert!(response.starts_with("HTTP/1.1 404 "), "{response}");
    assert!(apps.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_headers_a_signature_covers_are_the_request_s() {
    let target = "/games/site/notes";
    let unauthorized = async |headers: &HeaderMap, why: &str| {
        let apps = Arc::new(Echo::default());
        let response = exchange(&apps, &request_with("POST", target, "", headers)).await;
        assert!(response.starts_with("HTTP/1.1 401 "), "{why}: {response}");
    };
    let mut changed = headed(target, b"");
    drop(changed.insert("content-type", HeaderValue::from_static("text/html")));
    unauthorized(&changed, "another value").await;
    let mut lacking = headed(target, b"");
    drop(lacking.remove("oleaph-headers"));
    unauthorized(&lacking, "not said").await;

    // Names that cover nothing more, which the signature would bear.
    let (signer, _) = signer_of(1);
    let line = (&Method::POST, "x", target);
    let plain = signer.headers(line, b"", soon()).unwrap();
    assert!(!plain.contains_key("oleaph-headers"), "none covered");
    for names in ["x-gone", "a b", "", "x-gone,"] {
        let mut headers = plain.clone();
        drop(headers.insert("oleaph-headers", HeaderValue::from_str(names).unwrap()));
        unauthorized(&headers, names).await;
    }
    for name in ["host", "oleaph-expiry"] {
        let mut covered = HeaderMap::new();
        let value = plain.get(name).cloned();
        let value = value.unwrap_or_else(|| HeaderValue::from_static("x"));
        drop(covered.insert(name, value));
        let headers = signer.covering(&covered, line, b"", soon()).unwrap();
        unauthorized(&headers, name).await;
    }
    let mut twice = headed(target, b"");
    drop(twice.insert(
        "oleaph-headers",
        HeaderValue::from_static("content-type, x-tag, x-tag"),
    ));
    unauthorized(&twice, "twice").await;
}
