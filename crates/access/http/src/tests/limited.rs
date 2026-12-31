//! Apps whose authors say how often each may ask for something.

use std::sync::Arc;

use futures_util::SinkExt as _;
use hyper::Method;
use hyper::header::HeaderMap;
use oleaph_rates::Rules;
use oleaph_storage::{Candidate, Cohort, Digest};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::socket::{opened, text};
use super::speaking::closed;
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
async fn whoever_burned_their_fuel_is_turned_away_and_nobody_else() {
    // Each call burns 10.
    let apps = limited("15fuel 60000 caller /*");
    let requests = [1, 1, 1, 2].map(|seed| signed(seed, "/games/shop/stock"));
    let refused = too_often(&apps, &requests).await;
    assert_eq!(refused, [false, false, true, false]);
    assert_eq!(apps.calls.lock().unwrap().len(), 3);
}

/// A connection to `chat` of `apps` that the signer of `1` opened, and what
/// it has no fuel left after: two messages, answered each.
async fn chatted(apps: &Arc<Echo>) -> WebSocketStream<TcpStream> {
    let (signer, _) = signer_of(1);
    let line = (&Method::GET, "x", "/games/chat/room");
    let headers: HeaderMap = signer.headers(line, b"", soon()).unwrap();
    let headers = headers.iter().map(|(name, value)| {
        let value = value.to_str().unwrap();
        format!("{name}: {value}\r\n")
    });
    let (head, stream) = opened(apps, &headers.collect::<String>()).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    assert_eq!(text(&mut socket).await, "welcome");
    for _ in 0..2 {
        socket.send(Message::text("hello")).await.unwrap();
        assert_eq!(text(&mut socket).await, "HELLO");
    }
    socket
}

/// Lets each burn what opening a connection and two messages do.
const THREE_CALLS: &str = "25fuel 60000 caller /*";

//= docs/apps.md#limit-how-much-fuel-each-may-burn
//# When none is left, the next message closes the connection with the code
//# `1008`.
#[tokio::test]
async fn a_websocket_ends_once_whoever_opened_it_has_no_fuel_left() {
    let mut socket = chatted(&limited(THREE_CALLS)).await;
    socket.send(Message::text("hello")).await.unwrap();
    let (code, why) = closed(&mut socket).await;
    assert_eq!(code, CloseCode::Policy);
    assert!(why.contains("no fuel is left"), "{why}");
}

#[tokio::test]
async fn an_app_hears_that_a_connection_ends_though_no_fuel_is_left() {
    let apps = limited(THREE_CALLS);
    let mut socket = chatted(&apps).await;
    let leaving = CloseFrame {
        code: CloseCode::Away,
        reason: "away".into(),
    };
    socket.close(Some(leaving)).await.unwrap();
    assert_eq!(closed(&mut socket).await, (CloseCode::Away, "away".into()));
    assert_eq!(apps.calls.lock().unwrap().len(), 4);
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

//= docs/apps.md#pause-an-app
//# Whoever asks for it is answered `503 Service Unavailable`, with
//# `retry-after`, and the app does not run for it.
#[tokio::test]
async fn nobody_may_ask_for_what_is_paused_until_then() {
    let paused = |pause: &str| {
        let apps = Arc::new(Echo::default());
        apps.pauses.set(pause.parse().unwrap()).unwrap();
        apps
    };
    let until = super::NOW + 1_500;
    let apps = paused(&format!("POST+/buy@{until},/gone@{}", super::NOW));
    for app in ["shop", "site"] {
        // Its body never comes, and is not waited for.
        let mut asks = request("POST", &format!("/games/{app}/buy"), "sword");
        asks.truncate(asks.len() - 5);
        let answer = exchange(&apps, &asks).await;
        assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
        assert!(answer.contains("retry-after: 2\r\n"), "{answer}");
        assert!(answer.contains("the app is paused for this"), "{answer}");
        assert!(apps.calls.lock().unwrap().is_empty());
    }
    for (method, target) in [("GET", "/games/shop/buy"), ("POST", "/games/shop/gone")] {
        let answer = exchange(&apps, &request(method, target, "")).await;
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    }
}
