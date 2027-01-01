//! Apps served at domains of their owners' own.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hyper::{Method, Request};
use oleaph_shard::SpaceId;
use oleaph_storage::{Incoming, Response};

use super::hosted::{at, hosted};
use super::hosted::{beside, tried};
use super::{Echo, GAMES, exchange, request_with, signer_of, soon};
use crate::asked::{Domains, Visit};
use crate::pages::Address;
use crate::{LISTED, Names as Served, Untold};

/// The name whose record says which app `shop.example` is of.
const RECORD: &str = "_oleaph.shop.example";

/// The `TXT` records of domain names, as a test sets them, and the names
/// asked for.
#[derive(Debug, Default)]
pub(super) struct Names {
    said: Mutex<BTreeMap<String, Said>>,
    asked: Mutex<Vec<String>>,
}

/// What is said of one name.
type Said = Result<Vec<String>, Untold>;

impl Names {
    pub(super) fn texts(&self, name: &str) -> Said {
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.push(name.to_owned());
        drop(asked);
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.get(name).cloned().unwrap_or_else(|| Ok(Vec::new()))
    }

    /// Has the records of `name` say `said` from now on.
    fn say(&self, name: &str, said: Result<&[&str], Untold>) {
        let said = said.map(|texts| texts.iter().map(|text| (*text).to_owned()).collect());
        let mut held = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let _before = held.insert(name.to_owned(), said);
    }

    fn asked(&self) -> usize {
        let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.len()
    }
}

/// What `site` answers to a request encoded as `args`, if it is for the
/// domains it lists.
pub(super) fn listing(args: &[u8]) -> Option<Response> {
    let (_, target, _, _) = Incoming::try_from(args).ok()?.into_parts();
    let listed = b"shop.example\r\nWWW.shop.example\nelse.example\n".to_vec();
    (&*target == LISTED).then(|| Response::new(200, Vec::new(), listed))
}

/// The apps of [`Echo`], and `shop.example` which names `site` as its own.
fn shop() -> Arc<Echo> {
    let apps = hosted();
    apps.names.say(RECORD, Ok(&["site.games"]));
    apps
}

/// Whether the server tells a proxy that it serves an app at `domain`.
async fn served(apps: &Arc<Echo>, domain: &str) -> bool {
    let target = format!("/_domains?domain={domain}");
    let answer = exchange(apps, &at("127.0.0.1:8080", "GET", &target, "")).await;
    if answer.starts_with("HTTP/1.1 200 OK\r\n") {
        assert!(answer.ends_with("site.games"), "{answer}");
        return true;
    }
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    false
}

#[tokio::test]
async fn a_domain_and_an_app_that_name_each_other_reach_its_handler() {
    let apps = shop();
    let answer = exchange(&apps, &at("Shop.example:8443", "POST", "/notes?x=2", "hi")).await;
    assert!(answer.starts_with("HTTP/1.1 201 Created\r\n"), "{answer}");
    let calls = apps.calls.lock().unwrap().clone();
    let (space, call) = calls.last().unwrap();
    assert_eq!(*space, SpaceId::new(7));
    let (_, target, told, body) = Incoming::try_from(call.args().concat().as_slice())
        .unwrap()
        .into_parts();
    assert_eq!(
        (&*target, body.as_slice()),
        ("/notes?x=2", b"hi".as_slice())
    );
    let told_of = |named: &str| -> Vec<_> {
        let of = told.iter().filter(|(name, _)| &**name == named);
        of.map(|(_, value)| String::from_utf8(value.clone()).unwrap())
            .collect()
    };
    assert_eq!(told_of("host"), ["site.games.apps.example"]);
    assert_eq!(told_of("x-forwarded-host"), ["shop.example:8443"]);
}

#[tokio::test]
async fn a_request_to_an_apps_origin_names_no_domain_whatever_it_says() {
    let apps = shop();
    let claims = "GET / HTTP/1.1\r\nhost: site.games.apps.example\r\nx-forwarded-host: evil.example\r\nconnection: close\r\n\r\n";
    let _answer = exchange(&apps, claims.as_bytes()).await;
    let calls = apps.calls.lock().unwrap().clone();
    let (_, call) = calls.last().unwrap();
    let (_, target, told, _) = Incoming::try_from(call.args().concat().as_slice())
        .unwrap()
        .into_parts();
    assert_eq!(&*target, "/");
    assert!(told.iter().all(|(name, _)| &**name != "x-forwarded-host"));
}

#[tokio::test]
async fn a_domain_is_served_only_if_both_sides_say_so() {
    let apps = shop();
    let names = &apps.names;
    names.say("_oleaph.www.shop.example", Ok(&["site.games"]));
    names.say("_oleaph.unlisted.example", Ok(&["site.games"]));
    names.say("_oleaph.else.example", Ok(&["site.games", "site.games"]));
    names.say("_oleaph.procedures.example", Ok(&["shop.games"]));
    names.say("_oleaph.nowhere.example", Ok(&["site.nowhere"]));
    names.say("_oleaph.odd.example", Ok(&["site.games.more"]));
    for (domain, is_served) in [
        ("shop.example", true),
        ("SHOP.example", true),
        ("www.shop.example", true),
        ("unlisted.example", false),
        ("else.example", false),
        ("procedures.example", false),
        ("nowhere.example", false),
        ("odd.example", false),
        ("unknown.example", false),
        ("site.games.apps.example", false),
    ] {
        assert_eq!(served(&apps, domain).await, is_served, "{domain}");
    }
    let asked = apps.calls.lock().unwrap().len();
    assert_eq!(asked, 4, "handlers alone, which one record names");
    let unasked = exchange(&apps, &at("127.0.0.1", "GET", "/_domains", "")).await;
    assert!(unasked.starts_with("HTTP/1.1 404 "), "{unasked}");
    let elsewhere = exchange(&apps, &at("unlisted.example", "GET", "/notes", "")).await;
    assert!(elsewhere.starts_with("HTTP/1.1 404 "), "{elsewhere}");
}

//= docs/https.md#certificates-from-an-authority
//# Nobody can have one made for a name that the node does not serve.
#[tokio::test]
async fn a_server_is_there_for_its_base_and_the_origins_and_domains_of_its_apps() {
    let names = Served::of(shop());
    assert!(format!("{names:?}").starts_with("Names { domains: "));
    for (name, is_served) in [
        ("apps.example", true),
        ("site.games.apps.example", true),
        ("shop.example", true),
        ("shop.games.apps.example", false),
        ("site.open.apps.example", false),
        ("site.nowhere.apps.example", false),
        ("games.apps.example", false),
        ("a.site.games.apps.example", false),
        ("unknown.example", false),
        ("localhost", false),
    ] {
        assert_eq!(names.is_served(name).await, is_served, "{name}");
    }
    for (shown, is_served) in [(tried(), true), (beside(b"gone"), false)] {
        let name = format!("{shown}.games.apps.example");
        assert_eq!(names.is_served(&name).await, is_served, "{name}");
    }
    let nowhere = Served::of(Arc::new(Echo::default()));
    assert!(!nowhere.is_served("shop.example").await);
}

#[tokio::test]
async fn a_server_with_no_origins_of_apps_serves_no_domains() {
    let apps = Arc::new(Echo::default());
    apps.names.say(RECORD, Ok(&["site.games"]));
    let answer = exchange(&apps, &at("shop.example", "GET", "/notes", "")).await;
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    assert_eq!(apps.names.asked(), 0);
}

#[tokio::test]
async fn a_server_tells_which_app_is_at_a_host() {
    let apps = shop();
    let asks = [
        ("shop.example", "", "200 OK"),
        ("site.games.apps.example", "", "200 OK"),
        ("site.games.apps.example", "?host=shop.example", "200 OK"),
        (
            "shop.example",
            "?host=SITE.games.apps.example:443",
            "200 OK",
        ),
        // No record names an app there.
        ("shop.example", "?host=evil.example", "404 Not Found"),
        ("shop.example", "?host=", "404 Not Found"),
        // There is no such space.
        (
            "shop.example",
            "?host=site.nowhere.apps.example",
            "404 Not Found",
        ),
    ];
    for (host, query, status) in asks {
        let path = format!("/.well-known/oleaph-place{query}");
        let told = exchange(&apps, &at(host, "GET", &path, "")).await;
        assert!(
            told.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{told}"
        );
        let place = format!("\r\n\r\n{}/site", GAMES.get());
        assert_eq!(told.ends_with(&place), status == "200 OK", "{told}");
    }
}

#[tokio::test]
async fn a_request_to_a_domain_is_signed_for_the_apps_origin() {
    let apps = shop();
    for host in ["shop.example", "site.games.apps.example"] {
        let told = exchange(&apps, &at(host, "GET", "/.well-known/oleaph-host", "")).await;
        assert!(told.starts_with("HTTP/1.1 200 OK\r\n"), "{told}");
        assert!(told.ends_with("\r\n\r\nsite.games.apps.example"), "{told}");
    }
    let (signer, _) = signer_of(1);
    for (signed_for, status) in [
        ("site.games.apps.example", "201 Created"),
        ("shop.example", "401 Unauthorized"),
    ] {
        let headers = signer
            .headers((&Method::POST, signed_for, "/notes"), b"", soon())
            .unwrap();
        let request = request_with("POST", "/notes", "", &headers);
        let request = String::from_utf8(request).unwrap();
        let request = request.replacen("host: x\r\n", "host: shop.example\r\n", 1);
        let answer = exchange(&apps, request.as_bytes()).await;
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{answer}"
        );
    }
}

#[tokio::test]
async fn a_page_kept_for_a_domain_is_drawn_for_it_alone() {
    let apps = shop();
    let domains = Domains::default();
    let page = async |host: &str| {
        let request = Request::get("/notes")
            .header("host", host)
            .header("x-forwarded-host", "evil.example");
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        assert_eq!(domains.come(&apps, &mut parts).await, None);
        let visit = Visit::hosted("games".to_owned(), super::site().into(), &parts.uri);
        Address::of((SpaceId::new(7), &visit), &parts.method, &parts.headers)
            .unwrap()
            .at(parts.extensions.get())
    };
    let own = page("shop.example").await;
    let origin = page("site.games.apps.example").await;
    assert_ne!(own, origin);
    for (address, drawn_for) in [(own, Some("shop.example")), (origin, None)] {
        let call = address.call().unwrap();
        let (_, _, told, _) = Incoming::try_from(call.args().concat().as_slice())
            .unwrap()
            .into_parts();
        let named = told.iter().find(|(name, _)| &**name == "x-forwarded-host");
        let named = named.map(|(_, value)| std::str::from_utf8(value).unwrap());
        assert_eq!(named, drawn_for);
    }
}

#[tokio::test]
async fn what_a_look_found_stands_until_another_finds_otherwise() {
    let apps = shop();
    let domains = Arc::new(Domains::default());
    let site = async || domains.site(&apps, "shop.example").await.is_some();
    let later = async |passed| {
        tokio::time::advance(passed).await;
        // What is known is told at once, and looked at again behind it.
        let told = site().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        told
    };
    tokio::time::pause();
    let minutes = Duration::from_mins;
    assert!(site().await && site().await);
    assert_eq!(apps.names.asked(), 1, "remembered");
    assert!(later(minutes(4)).await);
    assert_eq!(apps.names.asked(), 1, "not old yet");
    apps.names.say(RECORD, Err(Untold));
    assert!(later(minutes(2)).await);
    assert_eq!(apps.names.asked(), 2);
    assert!(
        later(Duration::from_secs(20)).await,
        "no one told otherwise"
    );
    assert_eq!(apps.names.asked(), 2, "a look that failed rests");
    apps.names.say(RECORD, Ok(&[]));
    assert!(
        later(Duration::from_secs(20)).await,
        "found out by this look"
    );
    assert_eq!(apps.names.asked(), 3);
    assert!(!site().await);
    apps.names.say(RECORD, Ok(&["site.games"]));
    assert!(!later(Duration::from_secs(31)).await);
    assert!(site().await, "served again");
}

#[tokio::test]
async fn those_who_ask_at_once_wait_for_one_look() {
    let apps = shop();
    let domains = Domains::default();
    let site = async || domains.site(&apps, "shop.example").await.is_some();
    assert_eq!(tokio::join!(site(), site(), site()), (true, true, true));
    assert_eq!(apps.names.asked(), 1);
}

#[tokio::test]
async fn what_a_look_found_is_old_once_its_time_has_come() {
    let apps = shop();
    let domains = Domains::default();
    tokio::time::pause();
    assert!(domains.site(&apps, "shop.example").await.is_some());
    tokio::time::advance(Duration::from_mins(5)).await;
    assert!(domains.site(&apps, "shop.example").await.is_some());
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(apps.names.asked(), 2);
}
