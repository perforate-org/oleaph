//! `WebSockets` to `chat` whose client signs what it says.

use std::sync::Arc;

use futures_util::{SinkExt as _, StreamExt as _};
use oleaph_crypto::Trust;
use oleaph_storage::{CONNECTION_MESSAGE, Call, Caller, Deadline, Face, Said, connection_of};
use oleaph_web::vouched;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::socket::{opened, text};
use super::words::SignedIn;
use super::{Echo, GAMES, NOW, failures, signer_of, soon};
use crate::{CONNECTION_ID, SIGNED, Speaking, Witness};

/// Where the tests' connections are opened to.
const ROOM: (&str, &str) = ("x", "/games/chat/room");

fn said(text: &str) -> Said {
    Said::Text(text.into())
}

/// What the client of `seed` says on a connection to `line`, and its first
/// frame.
fn speaking(seed: u8, line: (&str, &str)) -> (Speaking, Vec<u8>) {
    Speaking::opening(signer_of(seed).0, line, 7, soon()).unwrap()
}

/// A connection to `chat` of `apps` that asked to sign what it says, before
/// its first frame.
async fn silent(apps: &Arc<Echo>, headers: &str) -> WebSocketStream<TcpStream> {
    let asked = format!("sec-websocket-protocol: other, {SIGNED}\r\n{headers}");
    let (head, stream) = opened(apps, &asked).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let chosen = format!("sec-websocket-protocol: {SIGNED}\r\n");
    assert!(head.contains(&chosen), "{head}");
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}

/// As [`silent`], once the client of `1` opened it and was welcomed.
async fn welcomed(apps: &Arc<Echo>) -> (WebSocketStream<TcpStream>, Speaking) {
    let mut socket = silent(apps, "").await;
    let (speaking, opening) = speaking(1, ROOM);
    socket.send(Message::binary(opening)).await.unwrap();
    assert_eq!(text(&mut socket).await, "welcome");
    (socket, speaking)
}

/// The code and the reason `socket` is closed with next.
pub(super) async fn closed(socket: &mut WebSocketStream<TcpStream>) -> (CloseCode, String) {
    match socket.next().await {
        Some(Ok(Message::Close(Some(frame)))) => (frame.code, frame.reason.as_str().to_owned()),
        other => panic!("not closed: {other:?}"),
    }
}

/// The calls `apps` were asked for, and of each who made it, the names and
/// numbers it tells of, and its body.
fn told(apps: &Echo) -> Vec<(Call, Caller, Vec<String>, Vec<u8>)> {
    let calls = apps.calls.lock().unwrap().clone();
    calls
        .into_iter()
        .map(|(_, call)| {
            let (_, _, headers, body) = call.incoming().unwrap().into_parts();
            let names = [CONNECTION_ID, CONNECTION_MESSAGE]
                .into_iter()
                .flat_map(|name| headers.iter().filter(move |(given, _)| &**given == name))
                .map(|(_, value)| String::from_utf8(value.clone()).unwrap())
                .collect();
            let caller = call.caller();
            (call, caller, names, body)
        })
        .collect()
}

/// The second call `apps` are asked for, once they are, as [`told`] shows it.
async fn second(apps: &Echo) -> (Call, Caller, Vec<String>, Vec<u8>) {
    loop {
        if let Some(call) = told(apps).into_iter().nth(1) {
            return call;
        }
        tokio::task::yield_now().await;
    }
}

/// Whether the members of a shard take `call` for its caller's.
fn is_vouched(call: &Call) -> bool {
    let trust = Trust::keys_only();
    vouched(
        call,
        ("games", Face::Handler),
        (Deadline::from_millis(NOW), &trust),
    )
    .is_ok()
}

#[tokio::test]
async fn each_message_is_a_call_by_who_signed_it() {
    let ann = signer_of(1).1;
    for witness in [Witness::Node, Witness::Caller] {
        let apps = Echo::default();
        apps.witness.set(witness).unwrap();
        let apps = Arc::new(apps);
        let (mut socket, mut speaking) = welcomed(&apps).await;
        for _ in 0..2 {
            let frame = speaking.say(&said("hello"), soon()).unwrap();
            socket.send(Message::binary(frame)).await.unwrap();
            assert_eq!(text(&mut socket).await, "HELLO");
        }
        let frame = speaking.close(1001, "away", soon()).unwrap();
        socket.send(Message::binary(frame)).await.unwrap();
        assert_eq!(closed(&mut socket).await, (CloseCode::Away, "away".into()));

        let told = told(&apps);
        let bodies: Vec<_> = told.iter().map(|(.., body)| body.as_slice()).collect();
        let hello = b"TEXT 5\r\nhello\r\n".as_slice();
        assert_eq!(
            bodies,
            [b"OPEN\r\n", hello, hello, b"CLOSE 6\r\n\x03\xe9away\r\n"]
        );
        let name = connection_of(ann, 7);
        for (number, (call, caller, names, _)) in told.iter().enumerate() {
            assert_eq!(*caller, Caller::Principal(ann));
            assert_eq!(names, &[name.clone(), number.to_string()]);
            assert_eq!(is_vouched(call), witness == Witness::Caller);
        }
        let deliveries: Vec<_> = told.iter().map(|(call, ..)| call.delivery()).collect();
        assert_ne!(deliveries.get(1), deliveries.get(2), "two messages");
        assert!(deliveries.iter().all(Option::is_some), "each once");
    }
}

#[tokio::test]
async fn a_connection_that_ends_unsigned_is_told_of_by_no_one() {
    for close in [true, false] {
        let apps = Arc::new(Echo::default());
        let (mut socket, _) = welcomed(&apps).await;
        if close {
            socket.close(None).await.unwrap();
        }
        drop(socket);
        let waiting = tokio::time::timeout(std::time::Duration::from_secs(10), second(&apps));
        let (_, caller, names, body) = waiting.await.expect("told in time");
        assert_eq!(caller, Caller::Anonymous);
        assert_eq!(names, [connection_of(signer_of(1).1, 7)], "the same name");
        assert_eq!(body, b"DISCONNECT\r\n");
    }
}

/// What a connection opened with `frame` is closed with, no one having been
/// told of it.
async fn unopened(frame: impl Into<Message>) -> (CloseCode, String) {
    let apps = Arc::new(Echo::default());
    let mut socket = silent(&apps, "").await;
    socket.send(frame.into()).await.unwrap();
    let closed = closed(&mut socket).await;
    assert!(told(&apps).is_empty(), "{closed:?}");
    closed
}

#[tokio::test]
async fn a_first_frame_that_does_not_check_out_opens_nothing() {
    let refused = async |frame: Vec<u8>, why: &str| {
        let (code, reason) = unopened(Message::binary(frame)).await;
        assert_eq!(code, CloseCode::Policy);
        assert!(reason.contains(why), "{why}: {reason}");
    };
    let (_, whole) = speaking(1, ROOM);
    let before = failures();
    refused(speaking(1, ("x", "/games/chat/other")).1, "signature").await;
    assert!(failures() > before, "it goes on record");
    refused(speaking(1, ("y", "/games/chat/room")).1, "signature").await;
    // Another nonce is another connection's.
    let mut renamed = whole.clone();
    *renamed.first_mut().unwrap() ^= 1;
    refused(renamed, "signature").await;
    let past = Speaking::opening(signer_of(1).0, ROOM, 7, Deadline::from_millis(NOW - 1)).unwrap();
    refused(past.1, "expired").await;
    refused([whole.as_slice(), b"OPEN\r\n"].concat(), "one signed event").await;
    refused(whole[..8].to_vec(), "one signed event").await;
    refused(Vec::new(), "one signed event").await;
    let (code, reason) = unopened(Message::text("hello")).await;
    assert_eq!(code, CloseCode::Policy);
    assert!(reason.contains("the first frame"), "{reason}");
}

#[tokio::test]
async fn a_message_that_does_not_check_out_ends_the_connection() {
    let (mut twice, _) = speaking(1, ROOM);
    let first = twice.say(&said("hello"), soon()).unwrap();
    let second = twice.say(&said("hello"), soon()).unwrap();
    let mut garbled = first.clone();
    garbled.extend(b"TEXT 1\r\na\r\n");
    let mut opening = first.clone();
    opening.truncate(first.len() - b"TEXT 5\r\nhello\r\n".len());
    opening.extend(b"OPEN\r\n");
    let theirs = speaking(2, ROOM).0.say(&said("hello"), soon()).unwrap();
    let late = speaking(1, ROOM)
        .0
        .say(&said("hello"), Deadline::from_millis(NOW - 1))
        .unwrap();
    for (frame, why) in [
        (Message::binary(second), "signature"),
        (Message::binary(theirs), "signature"),
        (Message::binary(late), "expired"),
        (Message::binary(garbled), "one signed event"),
        (Message::binary(opening), "one signed event"),
        (Message::text("hello"), "one signed event"),
    ] {
        let apps = Arc::new(Echo::default());
        let (mut socket, _) = welcomed(&apps).await;
        socket.send(frame).await.unwrap();
        let (code, reason) = closed(&mut socket).await;
        assert_eq!(code, CloseCode::Policy);
        assert!(reason.contains(why), "{why}: {reason}");
        while socket.next().await.is_some() {}
        let bodies: Vec<_> = told(&apps).into_iter().map(|(.., body)| body).collect();
        assert!(!bodies.iter().any(|body| body.starts_with(b"TEXT")));
    }
    // The same frame again is not the next one.
    let apps = Arc::new(Echo::default());
    let (mut socket, _) = welcomed(&apps).await;
    socket.send(Message::binary(first.clone())).await.unwrap();
    assert_eq!(text(&mut socket).await, "HELLO");
    socket.send(Message::binary(first)).await.unwrap();
    assert_eq!(closed(&mut socket).await.0, CloseCode::Policy);
}

#[tokio::test]
async fn a_handler_that_refuses_the_caller_closes_the_connection() {
    for refusing in ["x-refuse: yes\r\n", "x-plain: yes\r\n"] {
        let apps = Arc::new(Echo::default());
        let mut socket = silent(&apps, refusing).await;
        let opening = speaking(1, ROOM).1;
        socket.send(Message::binary(opening)).await.unwrap();
        let (code, reason) = closed(&mut socket).await;
        assert_eq!(code, CloseCode::Policy);
        assert!(reason.contains("did not accept"), "{reason}");
    }
}

#[tokio::test]
async fn a_signed_connection_listens_on_channels_too() {
    let apps = Arc::new(Echo::default());
    let mut socket = silent(&apps, "x-grip: yes\r\n").await;
    let (mut speaking, opening) = speaking(1, ROOM);
    socket.send(Message::binary(opening)).await.unwrap();
    assert_eq!(text(&mut socket).await, "welcome");
    let frame = speaking.say(&said("hi all"), soon()).unwrap();
    socket.send(Message::binary(frame)).await.unwrap();
    assert_eq!(text(&mut socket).await, "HI ALL", "through its channel");
}

#[tokio::test]
async fn a_message_of_bytes_as_long_as_a_body_is_heard() {
    let apps = Arc::new(Echo::default());
    let (mut socket, mut speaking) = welcomed(&apps).await;
    let long = "a".repeat(crate::MOST_MESSAGE - 64);
    let frame = speaking.say(&said(&long), soon()).unwrap();
    assert!(frame.len() > crate::MOST_MESSAGE, "with its signature");
    socket.send(Message::binary(frame)).await.unwrap();
    assert_eq!(text(&mut socket).await, long.to_ascii_uppercase());
}

#[tokio::test]
async fn whoever_signs_out_says_nothing_more_on_a_connection() {
    let (apps, ann) = (Arc::new(Echo::default()), SignedIn::new());
    let opened = || Speaking::opening(ann.signer.clone(), ROOM, 7, soon()).unwrap();
    let mut early = silent(&apps, "").await;
    early.send(Message::binary(opened().1)).await.unwrap();
    assert_eq!(closed(&mut early).await.0, CloseCode::Policy, "not heard");

    ann.known_to(&apps, GAMES);
    let mut socket = silent(&apps, "").await;
    let (mut speaking, opening) = opened();
    socket.send(Message::binary(opening)).await.unwrap();
    assert_eq!(text(&mut socket).await, "welcome");
    let frame = speaking.say(&said("hello"), soon()).unwrap();
    socket.send(Message::binary(frame)).await.unwrap();
    assert_eq!(text(&mut socket).await, "HELLO");

    ann.leaves(&apps);
    let frame = speaking.say(&said("hello"), soon()).unwrap();
    socket.send(Message::binary(frame)).await.unwrap();
    assert_eq!(closed(&mut socket).await.0, CloseCode::Policy);
}
