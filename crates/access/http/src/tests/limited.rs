//! Apps whose authors say how often each may ask for something.

use std::sync::Arc;

use hyper::Method;
use hyper::header::HeaderMap;
use oleaph_rates::Rules;
use oleaph_storage::{Candidate, Cohort, Digest};

use super::{Echo, exchange, request, request_with, signer_of, soon};

/// Apps that say `limits`.
fn limited(limits: &str) -> Arc<Echo> {
    let apps = Arc::new(Echo::default());
    apps.limits.set(Rules::read(limits)).unwrap();
    apps
}

/// Which of `requests`, which come one after another over one connection, are
/// said to come too often.
async fn too_often(apps: &Arc<Echo>, requests: &[Vec<u8>]) -> Vec<bool> {
    let (last, others) = requests.split_last().unwrap();
    let others = others.iter().map(|request| {
        let text = String::from_utf8(request.clone()).unwrap();
        text.replace("connection: close\r\n", "")
    });
    let all = others.collect::<String>().into_bytes();
    let answers = exchange(apps, &[&all, last.as_slice()].concat()).await;
    let answers = answers.split("HTTP/1.1 ").skip(1);
    answers.map(|answer| answer.starts_with("429 ")).collect()
}

/// A `GET` of `target`, signed by the signer that `seed` tells from others.
fn signed(seed: u8, target: &str) -> Vec<u8> {
    let (signer, _) = signer_of(seed);
    let headers: HeaderMap = signer
        .headers((&Method::GET, "x", target), b"", soon())
        .unwrap();
    request_with("GET", target, "", &headers)
}

//= docs/apps.md#limit-how-often-each-may-ask
//# A request beyond a limit is answered `429 Too Many Requests`, with
//# `retry-after`, and the app does not run for it.
#[tokio::test]
async fn a_caller_who_asks_too_often_is_turned_away_and_nobody_else() {
    for (target, other) in [
        ("/games/shop/stock", "/games/shop/price"),
        ("/games/site/stock", "/games/site/price"),
    ] {
        let apps = limited("2 60000 caller GET /stock");
        let asked = [
            (1, target),
            (1, target),
            (1, target),
            (2, target),
            (1, other),
        ];
        let requests = asked.map(|(seed, asked_for)| signed(seed, asked_for));
        let refused = too_often(&apps, &requests).await;
        assert_eq!(refused, [false, false, true, false, false], "{target}");
        assert_eq!(apps.calls.lock().unwrap().len(), 4, "it ran for the others");
    }
}

#[tokio::test]
async fn whoever_is_turned_away_hears_when_to_ask_again() {
    let apps = limited("1 60000 caller /*");
    let hers = [
        signed(1, "/games/shop/stock"),
        signed(1, "/games/shop/stock"),
    ];
    let hers = hers.map(|request| String::from_utf8(request).unwrap());
    let both = hers.concat().replacen("connection: close\r\n", "", 1);
    let answers = exchange(&apps, both.as_bytes()).await;
    assert!(answers.contains("\r\nretry-after: 60\r\n"), "{answers}");
    let says = "\r\n\r\nasked too often: ask again in 60 s";
    assert!(answers.ends_with(says), "{answers}");
}

#[tokio::test]
async fn an_app_whose_limits_nobody_can_read_answers_nobody() {
    let apps = limited("none");
    // Its body never comes, and is not waited for.
    let mut asks = request("POST", "/games/shop/buy", "sword");
    asks.truncate(asks.len() - 5);
    let answer = exchange(&apps, &asks).await;
    assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
    assert!(apps.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_version_that_some_get_has_limits_of_its_own() {
    let apps = Arc::new(Echo::default());
    let all = Cohort::new(1, "50%".parse().unwrap());
    let candidate = Candidate::new(Digest::component(b"three"), all);
    apps.candidate
        .set(("site".parse().unwrap(), candidate))
        .unwrap();
    apps.of_candidate
        .set(Rules::read("1 60000 caller /*"))
        .unwrap();
    let turned_away = |seed| {
        let twice = [signed(seed, "/games/site/a"), signed(seed, "/games/site/a")];
        let apps = Arc::clone(&apps);
        async move { too_often(&apps, &twice).await == [false, true] }
    };
    let mut away = 0_usize;
    for seed in 1..=12 {
        away += usize::from(turned_away(seed).await);
    }
    assert!((1..12).contains(&away), "{away} of 12 get that version");
}
