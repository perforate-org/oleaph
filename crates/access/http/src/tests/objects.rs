//! A request fetches an object of an app's bucket by a voucher.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::Method;
use hyper::header::{COOKIE, HeaderMap, HeaderName, HeaderValue};
use oleaph_objects::{Access, Catalog, Holder, Moment, Secret, Upload, Voucher, Vouchers, When};
use oleaph_storage::{Digest, Edition, Response};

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
            "no space",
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
async fn an_apps_origin_fetches_its_spaces_objects() {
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

/// What the handler of `site` responds to a request whose path names a
/// file: where the object is.
pub(super) fn pointing(args: &[u8]) -> Option<Response> {
    let at = [
        ("/file/own", 200, "/_objects/files/a%20b.txt"),
        ("/file/open", 200, "/_objects/open/a.txt"),
        ("/file/theirs", 200, "/_objects/attached/a/x.txt"),
        ("/file/gone", 200, "/_objects/files/none"),
        ("/file/nowhere", 200, "https://elsewhere.example/a"),
        ("/file/formed", 200, "/_objects/files/a.js"),
        ("/file/denied", 403, "/_objects/files/a%20b.txt"),
    ];
    let asks = |path: &str| args.windows(path.len()).any(|part| part == path.as_bytes());
    let (_, status, pointer) = at.into_iter().find(|(path, ..)| asks(path))?;
    let headers = [
        ("X-Accel-Redirect", pointer),
        ("etag", "\"page\""),
        ("cache-control", "public, max-age=9"),
        ("oleaph-kept-while", "a"),
        ("connection", "upgrade"),
        ("Content-Length", "4"),
    ];
    let formed = asks("/file/formed").then_some(("oleaph-packed", "br, dcz"));
    let headers = headers.into_iter().chain(formed);
    let headers = headers.map(|(name, value)| (name.into(), value.as_bytes().to_vec()));
    Some(Response::new(status, headers.collect(), b"page".to_vec()))
}

#[tokio::test]
async fn a_handler_points_to_an_object_the_server_answers_with() {
    let apps = vouched(bearer(Access::Read)).await;
    let now = UNIX_EPOCH.checked_add(Duration::from_millis(NOW)).unwrap();
    let files = [("files", "a b.txt", Some("site")), ("open", "a.txt", None)];
    for (bucket, key, app) in files {
        let store = app.map_or_else(|| apps.objects.clone(), |app| apps.objects.of_app(app));
        let catalog = Catalog::new(store);
        let bucket = bucket.parse().unwrap();
        catalog.create(&bucket, now).await.unwrap();
        let upload = Upload::of(b"hello file".to_vec()).typed("text/x");
        let at = (&bucket, &key.parse().unwrap());
        let _put = catalog.put(at, upload, When::Always, now).await.unwrap();
    }
    let asked = |method: &'static str, path: &'static str, said: &'static [(&str, &str)]| {
        let apps = Arc::clone(&apps);
        async move {
            let request = request_with(method, &format!("/games/site{path}"), "", &headers(said));
            exchange(&apps, &request).await
        }
    };
    for path in ["/file/own", "/file/open"] {
        let whole = asked("GET", path, &[]).await;
        assert!(whole.starts_with("HTTP/1.1 200 OK\r\n"), "{whole}");
        assert!(whole.ends_with("\r\n\r\nhello file"), "{whole}");
        for said in ["content-type: text/x", "cache-control: public, max-age=9"] {
            assert_eq!(whole.matches(said).count(), 1, "{whole}");
        }
        let (_, told) = whole.split_once("oleaph-request: ").unwrap();
        let others = whole.replace("oleaph-request: ", "");
        assert_eq!(told.find("\r\n"), Some(36), "a number: {whole}");
        for unsaid in ["accel", "page", "no-cache", "sandbox", "oleaph-", "upgrade"] {
            assert!(!others.contains(unsaid), "{unsaid}: {whole}");
        }
    }
    let part = asked("GET", "/file/own", &[("range", "bytes=6-")]).await;
    assert!(part.starts_with("HTTP/1.1 206 "), "{part}");
    assert!(part.contains("content-range: bytes 6-9/10\r\n"), "{part}");
    assert!(part.ends_with("\r\n\r\nfile"), "{part}");
    let head = asked("HEAD", "/file/own", &[]).await;
    assert!(head.contains("content-length: 10\r\n"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "{head}");
    let posted = asked("POST", "/file/own", &[]).await;
    assert!(posted.ends_with("hello file"), "{posted}");
    let same = asked("GET", "/file/own", &[("if-none-match", "*")]).await;
    assert!(same.starts_with("HTTP/1.1 304 "), "{same}");
    for (path, status) in [
        ("/file/theirs", 403),
        ("/file/gone", 404),
        ("/file/nowhere", 500),
    ] {
        let refused = asked("GET", path, &[]).await;
        assert!(
            refused.starts_with(&format!("HTTP/1.1 {status} ")),
            "{refused}"
        );
    }
    let denied = asked("GET", "/file/denied", &[]).await;
    assert!(denied.starts_with("HTTP/1.1 403 "), "{denied}");
    assert!(denied.ends_with("\r\n\r\npage"), "{denied}");
    assert!(!denied.contains("_objects"), "{denied}");
}

//= docs/apps.md#files-from-oleaph-storage
//# sends the best one that the browser reads
#[tokio::test]
async fn an_object_goes_in_the_smallest_form_the_browser_reads() {
    let apps = vouched(bearer(Access::Read)).await;
    let now = UNIX_EPOCH.checked_add(Duration::from_millis(NOW)).unwrap();
    let catalog = Catalog::new(apps.objects.of_app("site"));
    let bucket = "files".parse().unwrap();
    catalog.create(&bucket, now).await.unwrap();
    // The file the browser has is of the hash `0101…`.
    let since = format!("a.js.{}.dcz", "01".repeat(32));
    for (key, body) in [("a.js", "whole"), ("a.js.br", "brotli"), (&since, "since")] {
        let upload = Upload::of(body.as_bytes().to_vec()).typed("text/javascript");
        let at = (&bucket, &key.parse().unwrap());
        let _put = catalog.put(at, upload, When::Always, now).await.unwrap();
    }
    let has = format!(":{}=:", "AQEB".repeat(10) + "AQE");
    let other = format!(":{}=:", "AgIC".repeat(10) + "AgI");
    let short = ":AQEB:".to_owned();
    for (encodings, dictionary, body, encoding) in [
        ("gzip, br, zstd, dcb, dcz", Some(&has), "since", Some("dcz")),
        // What changed since that file lies nowhere.
        ("br, dcz", Some(&other), "brotli", Some("br")),
        ("br, dcz", Some(&short), "brotli", Some("br")),
        ("br, dcz", None, "brotli", Some("br")),
        ("br", Some(&has), "brotli", Some("br")),
        ("dcz;q=1, br;q=0", Some(&has), "since", Some("dcz")),
        ("gzip, BR;q=0.5", None, "brotli", Some("br")),
        ("gzip, br;q=0", None, "whole", None),
        ("br;q=0.000", None, "whole", None),
        ("gzip", None, "whole", None),
    ] {
        let mut said = vec![("accept-encoding", encodings)];
        said.extend(dictionary.map(|hash| ("available-dictionary", hash.as_str())));
        let request = request_with("GET", "/games/site/file/formed", "", &headers(&said));
        let got = exchange(&apps, &request).await;
        assert_eq!(status(&got), "200", "{got}");
        assert!(got.ends_with(&format!("\r\n\r\n{body}")), "{said:?}: {got}");
        let told = encoding.map(|name| format!("content-encoding: {name}\r\n"));
        assert_eq!(got.contains("content-encoding"), told.is_some(), "{got}");
        assert!(told.is_none_or(|told| got.contains(&told)), "{got}");
        assert!(
            got.contains("vary: accept-encoding, available-dictionary\r\n"),
            "{got}"
        );
        assert!(!got.contains("oleaph-packed"), "{got}");
    }
    // An object offered in no other form is none, whoever asks.
    let whole = [("accept-encoding", "br")];
    let request = request_with("GET", "/games/site/file/gone", "", &headers(&whole));
    assert_eq!(status(&exchange(&apps, &request).await), "404");
}

/// The versions of `site` that ran before.
pub(super) fn earlier() -> [Edition; 3] {
    ["three", "two", "one"].map(|body| Edition::of(Digest::component(body.as_bytes())))
}

/// What the handler of `site`, in its version `edition` or the one that runs,
/// responds to a request whose path names a file of some versions.
pub(super) fn left(edition: Option<Edition>, args: &[u8]) -> Option<Response> {
    let asks = |path: &str| args.windows(path.len()).any(|part| part == path.as_bytes());
    let [three, two, one] = earlier().map(Some);
    let respond = |status, headers: &[(&str, &str)], body: &str| {
        let headers = headers.iter();
        let headers = headers.map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()));
        Response::new(status, headers.collect(), body.as_bytes().to_vec())
    };
    let lost = respond(404, &[("Oleaph-Earlier", "ask")], "lost");
    if asks("/left/two") {
        let found = |body| respond(200, &[("x-accel-redirect", "/_objects/open/a.txt")], body);
        Some(match edition {
            of if of == two => found("two"),
            of if of == one => respond(200, &[], "one"),
            _ => lost,
        })
    } else if asks("/left/never") {
        Some(lost)
    } else if asks("/left/unsaid") && edition != three {
        Some(respond(404, &[("oleaph-earlier", "no")], "unsaid"))
    } else {
        asks("/left/").then(|| respond(200, &[], "of another"))
    }
}

//= docs/apps.md#files-from-oleaph-storage
//# So a page that is open while a new version takes over still finds the
//# scripts it loads later.
#[tokio::test]
async fn a_version_that_ran_before_still_has_its_files() {
    let apps = Arc::new(Echo::default());
    let now = UNIX_EPOCH.checked_add(Duration::from_millis(NOW)).unwrap();
    let catalog = Catalog::new(apps.objects.clone());
    let open = "open".parse().unwrap();
    catalog.create(&open, now).await.unwrap();
    let at = (&open, &"a.txt".parse().unwrap());
    let upload = Upload::of(b"a script".to_vec());
    let _put = catalog.put(at, upload, When::Always, now).await.unwrap();
    apps.hosting
        .set("https://apps.example".parse().unwrap())
        .unwrap();
    let asked = async |method: &str, host: &str, path: &str| {
        let request =
            format!("{method} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n");
        exchange(&apps, request.as_bytes()).await
    };
    let home = "site.games.apps.example";
    let found = asked("GET", home, "/left/two").await;
    assert_eq!(status(&found), "200", "{found}");
    assert!(found.ends_with("\r\n\r\na script"), "{found}");
    let head = asked("HEAD", home, "/left/two").await;
    assert!(head.contains("content-length: 8\r\n"), "{head}");
    let called = || {
        let calls = std::mem::take(&mut *apps.calls.lock().unwrap());
        let of = calls.iter().map(|(_, call)| call.edition());
        of.collect::<Vec<_>>()
    };
    let [three, two, one] = earlier().map(Some);
    let twice = [None, three, two, None, three, two];
    assert_eq!(called(), twice, "the last first");

    let never = asked("GET", home, "/left/never").await;
    assert_eq!(status(&never), "404", "{never}");
    assert!(never.ends_with("\r\n\r\nlost"), "{never}");
    assert!(!never.contains("earlier"), "the node's to know: {never}");
    assert_eq!(called(), [None, three, two, one], "each");
    let beside = format!("0{}-{home}", earlier()[2]);
    for (method, host, path) in [
        ("GET", home, "/left/unsaid"),
        ("POST", home, "/left/never"),
        ("GET", beside.as_str(), "/left/never"),
    ] {
        let lost = asked(method, host, path).await;
        assert_eq!(status(&lost), "404", "{lost}");
        assert_eq!(called().len(), 1, "{method} {host}{path}");
    }
}
