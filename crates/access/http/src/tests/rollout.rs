//! Apps that some people get another version of before everybody does.

use std::sync::Arc;

use hyper::Method;
use hyper::header::{CACHE_CONTROL, COOKIE, HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use oleaph_storage::{Call, Candidate, Cohort, Digest, Edition, Person};

use super::hosted::{at, hosted, running};
use super::{Echo, exchange, objects, request, request_with, signer_of, soon};
use crate::asked::Greeting;
use crate::{PERSON, Witness};

/// The third of the versions kept, which `share` of the people get.
fn widen(apps: &Echo, app: &str, share: &str) -> Edition {
    let digest = Digest::component(b"three");
    let candidate = Candidate::new(digest, Cohort::new(1, share.parse().unwrap()));
    apps.candidate
        .set((app.parse().unwrap(), candidate))
        .unwrap();
    Edition::of(digest)
}

fn headers(headers: &[(HeaderName, &str)]) -> HeaderMap {
    let header =
        |(name, value): &(HeaderName, &str)| (name.clone(), HeaderValue::from_str(value).unwrap());
    headers.iter().map(header).collect()
}

/// The calls made since this was last asked.
fn called(apps: &Echo) -> Vec<Call> {
    let calls = std::mem::take(&mut *apps.calls.lock().unwrap());
    calls.into_iter().map(|(_, call)| call).collect()
}

/// Whom the one call made since then is of.
fn person(apps: &Echo) -> Person {
    let calls = called(apps);
    let [call] = calls.as_slice() else {
        panic!("one call: {calls:?}");
    };
    call.person()
}

/// The name `response` gives a browser.
fn given(response: &str) -> Option<&str> {
    let (_, name) = response.split_once("set-cookie: oleaph-person=")?;
    let (name, says) = name.split_once(';')?;
    assert!(says.starts_with(" Path=/; Max-Age=2592000; SameSite=Lax\r\n"));
    Some(name)
}

#[tokio::test]
async fn a_browser_is_given_a_name_while_some_get_another_version() {
    let apps = Arc::new(Echo::default());
    let target = "/games/site/notes";
    let plain = exchange(&apps, &request("GET", target, "")).await;
    assert_eq!(given(&plain), None, "all get the same");
    let nobody = person(&apps);

    let _some = widen(&apps, "site", "50%");
    let greeted = exchange(&apps, &request("GET", target, "")).await;
    let name = given(&greeted).expect("a name");
    assert_eq!(name.len(), 22, "{name}");
    let named = person(&apps);
    assert_eq!(
        named,
        Person::named(name.as_bytes()),
        "of its first call too"
    );
    assert_ne!(named, nobody);
    let another = exchange(&apps, &request("GET", target, "")).await;
    assert_ne!(given(&another), Some(name), "each their own");
    let _theirs = called(&apps);

    let cookies = format!("theme=dark; oleaph-person={name}");
    let back = headers(&[(COOKIE, &cookies)]);
    let again = exchange(&apps, &request_with("POST", target, "", &back)).await;
    assert_eq!(given(&again), None, "it has one");
    assert_eq!(person(&apps), named);
}

#[tokio::test]
async fn a_request_says_whom_it_is_of() {
    let apps = Arc::new(Echo::default());
    let (signer, principal) = signer_of(1);
    let header = HeaderName::from_static(PERSON);
    let both = headers(&[(COOKIE, "oleaph-person=ann"), (header.clone(), "bob")]);
    for target in ["/games/site/notes", "/games/shop/buy?arg=7"] {
        let _told = exchange(&apps, &request_with("POST", target, "", &both)).await;
        assert_eq!(person(&apps), Person::named(b"bob"), "{target}");
    }
    let _some = widen(&apps, "site", "50%");
    let target = "/games/site/notes";
    let by_them = |also: &HeaderMap| {
        let asked = (&Method::POST, "x", target);
        let mut headers = signer.headers(asked, b"", soon()).unwrap();
        headers.extend(also.clone());
        request_with("POST", target, "", &headers)
    };
    let theirs = exchange(&apps, &by_them(&HeaderMap::new())).await;
    assert_eq!(given(&theirs), None, "the principal tells them");
    assert_eq!(person(&apps), Person::named(principal.as_bytes()));
    let _at_a_browser = exchange(&apps, &by_them(&headers(&[(COOKIE, "oleaph-person=ann")]))).await;
    assert_eq!(person(&apps), Person::named(b"ann"), "as its pages are");
    let nameless = headers(&[(header, ""), (COOKIE, "oleaph-person=ann")]);
    let greeted = exchange(&apps, &request_with("POST", target, "", &nameless)).await;
    assert!(given(&greeted).is_some(), "no name is none");
}

//= docs/apps.md#who-gets-it
//# In a `bft` space it goes by what the signature covers: the header, which
//# `@oleaph/signer` sets from the page's cookie, or else who signed it.
#[tokio::test]
async fn where_only_the_caller_is_believed_a_signature_says_whom_a_call_is_of() {
    let apps = Arc::new(Echo::default());
    apps.witness.set(Witness::Caller).unwrap();
    let _some = widen(&apps, "site", "50%");
    let ann = headers(&[(COOKIE, "oleaph-person=ann")]);
    let bob = headers(&[(HeaderName::from_static(PERSON), "bob")]);
    let (signer, principal) = signer_of(1);
    for target in ["/games/site/notes", "/games/shop/buy"] {
        let unsigned = exchange(&apps, &request_with("POST", target, "", &ann)).await;
        assert_eq!(given(&unsigned), None);
        assert_eq!(person(&apps), Person::named(b"ann"), "{target}");
        let none = HeaderMap::new();
        for (covered, beside, whom) in [
            (&none, &ann, principal.as_bytes()),
            (&none, &bob, principal.as_bytes()),
            (&bob, &bob, b"bob"),
        ] {
            let asked = (&Method::POST, "x", target);
            let mut headers = signer.covering(covered, asked, b"", soon()).unwrap();
            headers.extend(beside.clone());
            let _answer = exchange(&apps, &request_with("POST", target, "", &headers)).await;
            assert_eq!(
                person(&apps),
                Person::named(whom),
                "{target} {covered:?} {beside:?}"
            );
        }
    }
}

#[tokio::test]
async fn whoever_gets_a_version_with_a_handler_is_answered_by_it() {
    for (share, handled) in [("0%", false), ("100%", true)] {
        let apps = Arc::new(Echo::default());
        let _some = widen(&apps, "shop", share);
        let answered = exchange(&apps, &request("POST", "/games/shop/buy", "")).await;
        let calls = called(&apps);
        assert_eq!(
            calls.iter().map(Call::is_web).collect::<Vec<_>>(),
            [handled],
            "{answered}"
        );
        assert_eq!(calls.first().unwrap().edition(), None, "the shard decides");
    }
}

#[tokio::test]
async fn a_version_that_is_tried_is_of_nobody() {
    let apps = hosted();
    let edition = widen(&apps, "site", "100%");
    let host = format!("0{edition}-site.games.apps.example");
    let tried = exchange(&apps, &at(&host, "GET", "/notes", "")).await;
    assert_eq!(given(&tried), None, "{tried}");
}

#[tokio::test]
async fn files_of_the_other_version_are_found_too() {
    let [three, two, one] = objects::earlier();
    let live = Edition::of(running());
    for (share, asked) in [
        ("100%", [None, Some(live), Some(two), Some(one)]),
        ("0%", [None, Some(three), Some(two), Some(one)]),
    ] {
        let apps = hosted();
        let _some = widen(&apps, "site", share);
        let home = "site.games.apps.example";
        let _never = exchange(&apps, &at(home, "GET", "/left/never", "")).await;
        let editions: Vec<_> = called(&apps).iter().map(Call::edition).collect();
        assert_eq!(editions, asked, "{share}");
    }
}

#[tokio::test]
async fn where_only_the_caller_is_believed_files_are_not_looked_for_by_the_cookie() {
    let [three, two, one] = objects::earlier();
    let live = Edition::of(running());
    let (signer, principal) = signer_of(1);
    let half = Cohort::new(1, "50%".parse().unwrap());
    let gets = |name: &[u8]| half.holds(Person::named(name));
    let theirs = gets(principal.as_bytes());
    let other = ["ann", "bob", "eve", "joe", "kim", "lee", "max", "sue"];
    let other = other
        .into_iter()
        .find(|name| gets(name.as_bytes()) != theirs);
    let cookie = format!("oleaph-person={}", other.expect("half of them do"));

    let apps = hosted();
    apps.witness.set(Witness::Caller).unwrap();
    let _some = widen(&apps, "site", "50%");
    let host = "site.games.apps.example";
    let asked = (&Method::GET, host, "/left/never");
    let mut sent = signer.headers(asked, b"", soon()).unwrap();
    sent.extend(headers(&[(COOKIE, &cookie)]));
    let request = request_with("GET", "/left/never", "", &sent);
    let request = String::from_utf8(request).unwrap();
    let at_home = request.replacen("host: x", &format!("host: {host}"), 1);
    let _never = exchange(&apps, at_home.as_bytes()).await;
    let editions: Vec<_> = called(&apps).iter().map(Call::edition).collect();
    let before = if theirs { live } else { three };
    assert_eq!(editions, [None, Some(before), Some(two), Some(one)]);
}

#[test]
fn an_answer_that_caches_share_gives_no_name() {
    let (_, greeting) = Greeting::new().unwrap();
    for (says, gives) in [
        (None, true),
        (Some("no-cache"), true),
        (Some("private, max-age=60"), true),
        (Some("Public"), false),
        (Some("max-age=31536000, immutable"), false),
        (Some("s-maxage=60"), false),
    ] {
        let mut answered =
            says.map_or_else(HeaderMap::new, |says| headers(&[(CACHE_CONTROL, says)]));
        greeting.give(&mut answered);
        assert_eq!(answered.contains_key(SET_COOKIE), gives, "{says:?}");
    }
}
