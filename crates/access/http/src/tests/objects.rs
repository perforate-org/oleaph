//! A request fetches an object of an app's bucket by a voucher.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::Method;
use hyper::header::{COOKIE, HeaderMap, HeaderName, HeaderValue};
use oleaph_objects::{Access, Catalog, Holder, Moment, Secret, Upload, Voucher, Vouchers, When};

use super::{Echo, NOW, exchange, request, request_with, signer_of, soon};

/// The bytes of the secrets the tests vouch by.
const SECRET: [u8; 16] = [7; 16];
const OTHER: [u8; 16] = [8; 16];

/// The secret of `bytes`, and its text.
fn secret(bytes: [u8; 16]) -> (Secret, String) {
    (
        Secret::from_bytes(&bytes).unwrap(),
        URL_SAFE_NO_PAD.encode(bytes),
    )
}

/// The apps of `games`, whose app `notes` made the bucket `attached`
/// holding `a/x.txt`, and vouched by [`SECRET`] with `voucher` and by
/// [`OTHER`] with a voucher to read `b/`.
async fn vouched(voucher: Voucher) -> Arc<Echo> {
    let apps = Arc::new(Echo::default());
    let notes = Catalog::new(apps.objects.of_app("notes"));
    let attached = "attached".parse().unwrap();
    let now = UNIX_EPOCH.checked_add(Duration::from_millis(NOW)).unwrap();
    notes.create(&attached, now).await.unwrap();
    let at = (&attached, &"a/x.txt".parse().unwrap());
    let upload = Upload::of(b"hello world".to_vec()).typed("text/plain");
    let _put = notes.put(at, upload, When::Always, now).await.unwrap();
    let vouchers = Vouchers::of(&notes);
    vouchers
        .vouch(&attached, secret(SECRET).0.id(), &voucher)
        .await
        .unwrap();
    let until = Moment::from_millis(NOW + 1000);
    let other = Voucher::new("b/", Access::Read, until, Holder::Bearer).unwrap();
    vouchers
        .vouch(&attached, secret(OTHER).0.id(), &other)
        .await
        .unwrap();
    apps
}

/// A voucher to read or write `a/` for the bearer, until a second after
/// the tests' moment.
fn bearer(access: Access) -> Voucher {
    Voucher::new(
        "a/",
        access,
        Moment::from_millis(NOW + 1000),
        Holder::Bearer,
    )
    .unwrap()
}

/// The headers named in `pairs`, with their values.
fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| {
            (
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            )
        })
        .collect()
}

/// The status line's code of `response`.
fn status(response: &str) -> &str {
    response.get(9..12).unwrap_or_default()
}

#[tokio::test]
async fn a_shared_link_reads_the_object_it_names() {
    let apps = vouched(bearer(Access::Read)).await;
    let (_, text) = secret(SECRET);
    let target = format!("/games/_objects/attached/a/x.txt?voucher={text}");
    let got = exchange(&apps, &request("GET", &target, "")).await;
    assert_eq!(status(&got), "200", "{got}");
    for header in [
        "content-type: text/plain",
        "x-content-type-options: nosniff",
        "content-security-policy: sandbox; default-src 'none'",
        "cache-control: private, no-cache",
        "etag: \"5eb63bbbe01eeed093cb22bb8f5acdc3\"",
        "content-length: 11",
    ] {
        assert!(got.contains(header), "{header}: {got}");
    }
    assert!(got.ends_with("\r\n\r\nhello world"), "{got}");
    let head = exchange(&apps, &request("HEAD", &target, "")).await;
    assert_eq!(status(&head), "200", "{head}");
    assert!(head.contains("content-length: 11"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "no body: {head}");
    for (range, code, end) in [
        ("bytes=6-", "206", "world"),
        ("bytes=0-4", "206", "hello"),
        ("bytes=-3", "206", "rld"),
        ("bytes=6-99", "206", "world"),
        ("bytes=4-4", "206", "\r\n\r\no"),
        ("bytes=-99", "206", "\r\n\r\nhello world"),
        ("bytes=11-", "416", "range lies outside the body"),
    ] {
        let ranged = headers(&[("range", range)]);
        let part = exchange(&apps, &request_with("GET", &target, "", &ranged)).await;
        assert_eq!(status(&part), code, "{range}: {part}");
        assert!(part.ends_with(end), "{range}: {part}");
    }
    let ranged = headers(&[("range", "bytes=6-")]);
    let part = exchange(&apps, &request_with("GET", &target, "", &ranged)).await;
    assert!(part.contains("content-range: bytes 6-10/11"), "{part}");
    let cached = headers(&[(
        "if-none-match",
        "\"other\", \"5eb63bbbe01eeed093cb22bb8f5acdc3\"",
    )]);
    let kept = exchange(&apps, &request_with("GET", &target, "", &cached)).await;
    assert_eq!(status(&kept), "304", "{kept}");
    let stale = headers(&[("if-none-match", "\"other\"")]);
    let fresh = exchange(&apps, &request_with("GET", &target, "", &stale)).await;
    assert_eq!(status(&fresh), "200", "another tag: {fresh}");
}

#[tokio::test]
async fn a_request_without_a_voucher_that_lets_it_reads_nothing() {
    let apps = vouched(bearer(Access::Read)).await;
    let (_, text) = secret(SECRET);
    let (_, other) = secret(OTHER);
    for (target, code, why) in [
        (
            "/games/_objects/attached/a/x.txt".to_owned(),
            "401",
            "no voucher",
        ),
        (
            format!("/games/_objects/attached/a/x.txt?voucher={other}"),
            "403",
            "a voucher for b/",
        ),
        (
            format!("/games/_objects/attached/a/y.txt?voucher={text}"),
            "404",
            "no such object",
        ),
        (
            format!("/games/_objects/attached/a/x.txt?voucher={text}&x=1"),
            "400",
            "another field",
        ),
        (
            format!("/games/_objects/attached/a/x.txt?voucher={text}&x"),
            "400",
            "a field without a value",
        ),
        (
            format!("/games/_objects/attached/a/x.txt?&voucher={text}&"),
            "200",
            "empty fields",
        ),
        (
            "/games/_objects/attached/a/x.txt?voucher=short".to_owned(),
            "400",
            "not a secret",
        ),
        (
            format!("/games/_objects/Bad/a/x.txt?voucher={text}"),
            "400",
            "a bad bucket",
        ),
        (
            format!("/other/_objects/attached/a/x.txt?voucher={text}"),
            "404",
            "no namespace",
        ),
    ] {
        let got = exchange(&apps, &request("GET", &target, "")).await;
        assert_eq!(status(&got), code, "{why}: {got}");
    }
    let target = format!("/games/_objects/attached/a/x.txt?voucher={text}");
    let posted = exchange(&apps, &request("POST", &target, "x")).await;
    assert_eq!(status(&posted), "405", "{posted}");
    let put = exchange(&apps, &request("PUT", &target, "over")).await;
    assert_eq!(status(&put), "403", "a voucher to read: {put}");
    let bad = headers(&[("range", "bytes=5-1")]);
    let got = exchange(&apps, &request_with("GET", &target, "", &bad)).await;
    assert_eq!(status(&got), "400", "{got}");
}

#[tokio::test]
async fn an_object_opened_to_anyone_is_read_without_a_voucher() {
    let apps = vouched(bearer(Access::Read)).await;
    let target = "/games/_objects/attached/a/x.txt";
    let closed = exchange(&apps, &request("GET", target, "")).await;
    assert_eq!(status(&closed), "401", "{closed}");
    let notes = Catalog::new(apps.objects.of_app("notes"));
    let attached = "attached".parse().unwrap();
    let until = Moment::from_millis(NOW + 1000);
    Vouchers::of(&notes)
        .open(&attached, &"a/x.txt".parse().unwrap(), until)
        .await
        .unwrap();
    let read = exchange(&apps, &request("GET", target, "")).await;
    assert_eq!(status(&read), "200", "{read}");
    assert!(read.ends_with("hello world"), "{read}");
    let put = exchange(&apps, &request("PUT", target, "over")).await;
    assert_eq!(status(&put), "401", "read only: {put}");
    let (_, other) = secret(OTHER);
    let named = exchange(
        &apps,
        &request("GET", &format!("{target}?voucher={other}"), ""),
    )
    .await;
    assert_eq!(
        status(&named),
        "403",
        "a voucher that does not let it: {named}"
    );
    let missing = exchange(
        &apps,
        &request("GET", "/games/_objects/attached/a/y.txt", ""),
    )
    .await;
    assert_eq!(status(&missing), "401", "not open: {missing}");
}

#[tokio::test]
async fn a_cookie_carries_the_voucher_of_a_page() {
    let apps = vouched(bearer(Access::Write)).await;
    let (_, text) = secret(SECRET);
    let (_, other) = secret(OTHER);
    let cookie = format!("theme=dark; oleaph-voucher={other}; oleaph-voucher={text}");
    let cookies = headers(&[(COOKIE.as_str(), &cookie)]);
    let typed = headers(&[
        (COOKIE.as_str(), &cookie),
        ("content-type", "text/markdown"),
    ]);
    let target = "/games/_objects/attached/a/new.txt";
    let many = (10..14_u8)
        .map(|byte| format!("oleaph-voucher={}; ", secret([byte; 16]).1))
        .collect::<Vec<_>>()
        .concat();
    let late = headers(&[(COOKIE.as_str(), &format!("{many}oleaph-voucher={text}"))]);
    let tried = exchange(
        &apps,
        &request_with("GET", "/games/_objects/attached/a/x.txt", "", &late),
    )
    .await;
    assert_eq!(
        status(&tried),
        "403",
        "only the first four cookies are tried: {tried}"
    );
    let put = exchange(&apps, &request_with("PUT", target, "# hi", &typed)).await;
    assert_eq!(status(&put), "200", "the second cookie lets it: {put}");
    assert!(put.contains("etag: \""), "{put}");
    let got = exchange(&apps, &request_with("GET", target, "", &cookies)).await;
    assert_eq!(status(&got), "200", "{got}");
    assert!(got.contains("content-type: text/markdown"), "{got}");
    assert!(got.ends_with("# hi"), "{got}");
}

#[tokio::test]
async fn a_voucher_issued_to_a_principal_is_redeemed_only_by_its_signature() {
    let (signer, principal) = signer_of(9);
    let (stranger, _) = signer_of(10);
    let until = Moment::from_millis(NOW + 1000);
    let voucher = Voucher::new("a/", Access::Read, until, Holder::Principal(principal)).unwrap();
    let apps = vouched(voucher).await;
    let (_, text) = secret(SECRET);
    let target = format!("/games/_objects/attached/a/x.txt?voucher={text}");
    let unsigned = exchange(&apps, &request("GET", &target, "")).await;
    assert_eq!(status(&unsigned), "403", "the secret alone: {unsigned}");
    for (who, code) in [(&stranger, "403"), (&signer, "200")] {
        let headers = who
            .headers((&Method::GET, "x", &target), b"", soon())
            .unwrap();
        let got = exchange(&apps, &request_with("GET", &target, "", &headers)).await;
        assert_eq!(status(&got), code, "{got}");
    }
}

#[tokio::test]
async fn an_apps_origin_fetches_its_namespaces_objects() {
    let apps = vouched(bearer(Access::Read)).await;
    apps.hosting
        .set("https://apps.example".parse().unwrap())
        .unwrap();
    let (_, text) = secret(SECRET);
    let fetched = format!(
        "GET /_objects/attached/a/x.txt HTTP/1.1\r\nhost: site.games.apps.example\r\n\
         cookie: oleaph-voucher={text}\r\nconnection: close\r\n\r\n"
    );
    let got = exchange(&apps, fetched.as_bytes()).await;
    assert_eq!(status(&got), "200", "{got}");
    assert!(got.ends_with("\r\n\r\nhello world"), "{got}");
}
