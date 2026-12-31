//! `WebSockets` to an app's handler: `chat`, which speaks events.

use std::sync::Arc;

use futures_util::{SinkExt as _, StreamExt as _};
use hyper::Request;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Incoming, Interpreted, Response};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::{Echo, Entrance, serve};
use crate::asked::Visit;
use crate::asked::rates::Tab;
use crate::socket::Opening;
use crate::{CONNECTION_ID, Channels, Keeping, Relay, serve_with};

/// The app of `games` whose handler speaks WebSocket events.
pub(super) fn chat() -> AppName {
    "chat".parse().unwrap()
}

/// What `chat`'s handler answers the request `args` hold: it accepts a
/// connection unless asked with `x-refuse`, welcomes it, echoes each
/// text in capitals, says goodbye and closes on `bye`, and answers a
/// close with a close. Asked with `x-grip`, it speaks GRIP instead
/// ([`gripped`]).
pub(super) fn chatted(args: &[u8]) -> Interpreted {
    let (_, _, asked, body) = Incoming::try_from(args).unwrap().into_parts();
    let has = |name: &str| asked.iter().any(|(given, _)| &**given == name);
    if !has(CONNECTION_ID) {
        // Not an event: a page.
        let response = Response::new(200, Vec::new(), b"page".to_vec());
        return Interpreted::Replied(Vec::try_from(&response).unwrap());
    }
    assert!(!has("upgrade") && !has("sec-websocket-key"));
    if has("x-grip") {
        return gripped(&body);
    }
    if has("x-plain") {
        // Events, but not said to be.
        let typed = vec![("content-type".into(), b"text/plain".to_vec())];
        let response = Response::new(200, typed, b"OPEN\r\n".to_vec());
        return Interpreted::Replied(Vec::try_from(&response).unwrap());
    }
    if has("x-refuse") {
        let response = Response::new(403, Vec::new(), b"not you".to_vec());
        return Interpreted::Replied(Vec::try_from(&response).unwrap());
    }
    match body.as_slice() {
        b"OPEN\r\n" => events(&[], b"OPEN\r\nTEXT 7\r\nwelcome\r\n"),
        b"TEXT 3\r\nbye\r\n" => events(&[], b"TEXT 7\r\ngoodbye\r\nCLOSE 5\r\n\x03\xe8bye\r\n"),
        b"TEXT 4\r\nfail\r\n" => Interpreted::Failed(b"no".to_vec()),
        b"DISCONNECT\r\n" => events(&[], b""),
        text if text.starts_with(b"TEXT ") => events(&[], &text.to_ascii_uppercase()),
        close if close.starts_with(b"CLOSE") => events(&[], close),
        other => panic!("not an event: {other:?}"),
    }
}

/// A response of `events`, with `headers` too.
fn events(headers: &[(&str, &str)], said: &[u8]) -> Interpreted {
    let mut typed = vec![(
        "content-type".into(),
        b"application/websocket-events".to_vec(),
    )];
    typed.extend(
        headers
            .iter()
            .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec())),
    );
    let response = Response::new(200, typed, said.to_vec());
    Interpreted::Replied(Vec::try_from(&response).unwrap())
}

/// `TEXT` of `text`, as an event.
fn text_event(text: &str) -> Vec<u8> {
    format!("TEXT {:x}\r\n{text}\r\n", text.len()).into_bytes()
}

/// What `chat`'s handler answers `body` with when it speaks GRIP: it
/// listens on `room` and welcomes each connection, publishes each text
/// on `room` in capitals, and leaves `room` on `leave`.
fn gripped(body: &[u8]) -> Interpreted {
    let control = |control: &str| text_event(&format!("c:{control}"));
    match body {
        b"OPEN\r\n" => {
            let mut said = b"OPEN\r\n".to_vec();
            said.extend(control(r#"{"type":"subscribe","channel":"room"}"#));
            said.extend(text_event("m:welcome"));
            said.extend(text_event("no prefix, dropped"));
            events(&[("sec-websocket-extensions", "grip")], &said)
        }
        b"TEXT 5\r\nleave\r\n" => {
            events(&[], &control(r#"{"type":"unsubscribe","channel":"room"}"#))
        }
        b"DISCONNECT\r\n" => events(&[], b""),
        text if text.starts_with(b"TEXT ") => {
            let said = text.split(|&byte| byte == b'\n').nth(1).unwrap();
            let said =
                String::from_utf8(said.strip_suffix(b"\r").unwrap().to_ascii_uppercase()).unwrap();
            let published = format!(r#"{{"type":"publish","channel":"room","content":"{said}"}}"#);
            events(&[], &control(&published))
        }
        close if close.starts_with(b"CLOSE") => events(&[], close),
        other => panic!("not an event: {other:?}"),
    }
}

/// A server of `apps`, and a client's connection to it that asked to
/// open a WebSocket to `chat` with `headers`: the server's answer to the
/// upgrade, and the stream after it.
pub(super) async fn opened(apps: &Arc<Echo>, headers: &str) -> (String, TcpStream) {
    opened_at(served(apps).await, headers).await
}

/// Where a new server of `apps` listens.
async fn served(apps: &Arc<Echo>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(tokio::spawn(serve(
        Entrance::plain(listener),
        Arc::clone(apps),
    )));
    addr
}

/// A client's connection to the server at `addr`, as [`opened`] makes
/// it.
async fn opened_at(addr: std::net::SocketAddr, headers: &str) -> (String, TcpStream) {
    asked_at(
        addr,
        &format!(
            "GET /games/chat/room HTTP/1.1\r\nhost: x\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\
             sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-version: 13\r\n{headers}\r\n"
        ),
    )
    .await
}

/// A client's connection to the server at `addr` that sent `request`:
/// the head of the server's answer, and the stream after it.
async fn asked_at(addr: std::net::SocketAddr, request: &str) -> (String, TcpStream) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    // Up to the end of the head, a byte at a time: what follows is the
    // socket's.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if stream.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        head.push(byte[0]);
    }
    (String::from_utf8(head).unwrap(), stream)
}

/// The next message on `socket`, which must be text and come within ten
/// seconds.
pub(super) async fn text(socket: &mut WebSocketStream<TcpStream>) -> String {
    let next = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next());
    match next.await.expect("no message in time").unwrap().unwrap() {
        Message::Text(text) => text.as_str().to_owned(),
        other @ (Message::Binary(_)
        | Message::Ping(_)
        | Message::Pong(_)
        | Message::Close(_)
        | Message::Frame(_)) => panic!("not text: {other:?}"),
    }
}

#[tokio::test]
async fn a_websocket_carries_each_message_to_the_handler_and_its_answer_back() {
    let apps = Arc::new(Echo::default());
    let (head, stream) = opened(&apps, "").await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    // RFC 6455's example key and its accept.
    assert!(
        head.contains("sec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "{head}"
    );
    let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    assert_eq!(text(&mut socket).await, "welcome");
    socket.send(Message::text("hello")).await.unwrap();
    assert_eq!(text(&mut socket).await, "HELLO");
    socket.send(Message::text("bye")).await.unwrap();
    assert_eq!(text(&mut socket).await, "goodbye");
    let Some(Ok(Message::Close(Some(frame)))) = socket.next().await else {
        panic!("not closed");
    };
    assert_eq!(
        (frame.code, frame.reason.as_str()),
        (CloseCode::Normal, "bye")
    );
    // Once the handler closed it, it is asked nothing more, not even about
    // the close the client answers with.
    while socket.next().await.is_some() {}
    let bodies: Vec<_> = apps
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|(_, call)| {
            assert_eq!(
                call.access(),
                oleaph_storage::Access::Write,
                "each event is an update"
            );
            let (_, target, headers, body) = Incoming::try_from(call.args().concat().as_slice())
                .unwrap()
                .into_parts();
            assert_eq!(&*target, "/room");
            let id = headers
                .iter()
                .find(|(name, _)| &**name == CONNECTION_ID)
                .unwrap();
            (id.1.clone(), body)
        })
        .collect();
    let ids: std::collections::BTreeSet<_> = bodies.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "one connection, one name");
    let said: Vec<_> = bodies.into_iter().map(|(_, body)| body).collect();
    assert_eq!(
        said,
        [
            &b"OPEN\r\n"[..],
            b"TEXT 5\r\nhello\r\n",
            b"TEXT 3\r\nbye\r\n"
        ]
    );
}

#[tokio::test]
async fn a_request_that_does_not_ask_for_all_of_an_upgrade_is_asked_as_it_is() {
    let apps = Arc::new(Echo::default());
    let addr = served(&apps).await;
    let whole = [
        "GET",
        "upgrade: websocket\r\n",
        "connection: Upgrade\r\n",
        "sec-websocket-version: 13\r\n",
    ];
    for lacking in 0..whole.len() {
        let mut parts = whole;
        parts[lacking] = [
            "PUT",
            "upgrade: h2c\r\n",
            "connection: keep-alive\r\n",
            "sec-websocket-version: 8\r\n",
        ][lacking];
        let [method, upgrade, connection, version] = parts;
        let request = format!(
            "{method} /games/chat/room HTTP/1.1\r\nhost: x\r\ncontent-length: 0\r\n{upgrade}{connection}\
             sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n{version}\r\n"
        );
        let (head, _stream) = asked_at(addr, &request).await;
        assert!(
            head.starts_with("HTTP/1.1 200"),
            "without {lacking}: {head}"
        );
    }
}

#[tokio::test]
async fn a_client_may_not_claim_to_tell_of_events() {
    let apps = Arc::new(Echo::default());
    let addr = served(&apps).await;
    let post = |headers: &str| {
        format!(
            "POST /games/chat/room HTTP/1.1\r\nhost: x\r\ncontent-length: 12\r\n{headers}\r\n\
             TEXT 2\r\nhi\r\n"
        )
    };
    for claiming in [
        "connection-id: 1\r\n",
        "Connection-Id: 1\r\ncontent-type: application/websocket-events\r\n",
        "content-type: application/websocket-events\r\n",
        "content-type: text/plain\r\ncontent-type: Application/WebSocket-Events ; a=b\r\n",
    ] {
        let (head, _stream) = asked_at(addr, &post(claiming)).await;
        assert!(head.starts_with("HTTP/1.1 403"), "{claiming}: {head}");
    }
    assert!(
        apps.calls.lock().unwrap().is_empty(),
        "the handler is asked of none"
    );
    let (head, _stream) = asked_at(addr, &post("content-type: text/plain\r\n")).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
}

#[tokio::test]
async fn a_websocket_the_handler_refuses_is_answered_as_it_responds() {
    let apps = Arc::new(Echo::default());
    let (head, _stream) = opened(&apps, "x-refuse: yes\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

#[tokio::test]
async fn a_websocket_whose_handler_answers_with_no_events_is_answered_so() {
    let apps = Arc::new(Echo::default());
    let (head, _stream) = opened(&apps, "x-plain: yes\r\n").await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("content-type: text/plain"), "{head}");
}

#[tokio::test]
async fn a_websocket_whose_handler_fails_closes_as_an_error() {
    let apps = Arc::new(Echo::default());
    let (_, stream) = opened(&apps, "").await;
    let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    assert_eq!(text(&mut socket).await, "welcome");
    socket.send(Message::text("fail")).await.unwrap();
    let Some(Ok(Message::Close(Some(frame)))) = socket.next().await else {
        panic!("not closed");
    };
    assert_eq!(frame.code, CloseCode::Error);
}

#[tokio::test]
async fn a_client_that_closes_tells_the_handler() {
    let apps = Arc::new(Echo::default());
    let (_, stream) = opened(&apps, "").await;
    let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    assert_eq!(text(&mut socket).await, "welcome");
    let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: CloseCode::Away,
        reason: "away".into(),
    };
    socket.close(Some(frame)).await.unwrap();
    while socket.next().await.is_some() {}
    let last = apps.calls.lock().unwrap().last().unwrap().1.clone();
    let (_, _, _, body) = Incoming::try_from(last.args().concat().as_slice())
        .unwrap()
        .into_parts();
    assert_eq!(body, b"CLOSE 6\r\n\x03\xe9away\r\n", "its code and reason");
}

/// A connection to `chat` at `addr` that speaks GRIP, once welcomed.
async fn gripping(addr: std::net::SocketAddr) -> WebSocketStream<TcpStream> {
    let (head, stream) = opened_at(addr, "x-grip: yes\r\n").await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let mut socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    assert_eq!(text(&mut socket).await, "welcome", "without its prefix");
    socket
}

#[tokio::test]
async fn what_a_handler_publishes_reaches_each_connection_that_listens() {
    let apps = Arc::new(Echo::default());
    let addr = served(&apps).await;
    let mut ann = gripping(addr).await;
    let mut bob = gripping(addr).await;
    ann.send(Message::text("hi all")).await.unwrap();
    assert_eq!(
        text(&mut ann).await,
        "HI ALL",
        "the one who said it hears it"
    );
    assert_eq!(text(&mut bob).await, "HI ALL");
    bob.send(Message::text("leave")).await.unwrap();
    // Once bob's leaving is answered, what ann says reaches ann alone.
    bob.send(Message::text("still here")).await.unwrap();
    assert_eq!(text(&mut ann).await, "STILL HERE");
    ann.send(Message::text("anyone?")).await.unwrap();
    assert_eq!(text(&mut ann).await, "ANYONE?");
    bob.send(Message::text("ping")).await.unwrap();
    assert_eq!(text(&mut ann).await, "PING");
    // Bob hears nothing of it: the next he hears is his own close.
    bob.close(None).await.unwrap();
    match bob.next().await {
        Some(Ok(Message::Close(_))) | None => {}
        other => panic!("bob heard {other:?}"),
    }
}

#[tokio::test]
async fn a_connection_listens_before_its_client_knows_that_it_is_open() {
    let request = Request::get("/games/chat/room")
        .header("upgrade", "websocket")
        .header("connection", "upgrade")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("sec-websocket-version", "13")
        .header("x-grip", "yes")
        .body(())
        .unwrap();
    let visit = Visit::of(request.uri()).unwrap();
    let asked = (request.method(), request.uri(), request.headers());
    let upgrade = hyper::upgrade::on(Request::new(()));
    let link = (
        upgrade,
        oleaph_edge::Asker::of(request.extensions()),
        Tab::default(),
    );
    let opening = Opening::of(asked, (SpaceId::new(1), &visit), link).unwrap();
    let channels = Arc::new(Channels::default());
    let answer = opening.open(Arc::new(Echo::default()), &channels).await;
    assert_eq!(answer.status(), 101);
    assert_eq!(channels.listened(), 1, "before its own task ran");
}

#[tokio::test]
async fn the_channels_of_one_server_are_no_other_servers() {
    let apps = Arc::new(Echo::default());
    let mut ann = gripping(served(&apps).await).await;
    let mut bob = gripping(served(&apps).await).await;
    ann.send(Message::text("hi")).await.unwrap();
    assert_eq!(text(&mut ann).await, "HI");
    bob.send(Message::text("me")).await.unwrap();
    assert_eq!(text(&mut bob).await, "ME", "not ann's HI first");
}

/// A relay that hands on to other channels, as nodes do.
#[derive(Debug, Default)]
struct Toward(std::sync::OnceLock<Arc<Channels>>);

impl Relay for Toward {
    fn relay(&self, channel: &[u8], message: &[u8]) {
        if let Some(channels) = self.0.get() {
            channels.hear(channel, message);
        }
    }
}

/// Where a new server of `apps` listens, its channels relayed by `relay`.
async fn relayed(apps: &Arc<Echo>, relay: Arc<Toward>) -> (std::net::SocketAddr, Arc<Channels>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let channels = Arc::new(Channels::relaying(relay));
    drop(tokio::spawn(serve_with(
        Entrance::plain(listener),
        Arc::clone(apps),
        (Arc::clone(&channels), Keeping::default(), None),
    )));
    (addr, channels)
}

#[tokio::test]
async fn what_is_published_at_one_server_reaches_another_through_its_relay() {
    let apps = Arc::new(Echo::default());
    let (to_ann, to_bob) = (Arc::new(Toward::default()), Arc::new(Toward::default()));
    let (ann_at, ann_hears) = relayed(&apps, Arc::clone(&to_bob)).await;
    let (bob_at, bob_hears) = relayed(&apps, Arc::clone(&to_ann)).await;
    to_bob.0.set(bob_hears).unwrap();
    to_ann.0.set(ann_hears).unwrap();
    let mut ann = gripping(ann_at).await;
    let mut bob = gripping(bob_at).await;
    ann.send(Message::text("over there?")).await.unwrap();
    assert_eq!(text(&mut ann).await, "OVER THERE?");
    assert_eq!(text(&mut bob).await, "OVER THERE?", "through the relay");
    bob.send(Message::text("yes")).await.unwrap();
    assert_eq!(text(&mut bob).await, "YES");
    assert_eq!(text(&mut ann).await, "YES", "and back, once");
}
