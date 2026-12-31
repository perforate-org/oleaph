//! A client that follows answers over a connection to a server.

use std::sync::Arc;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::{Act, Echo, Live, Script};
use crate::tests::socket::text;
use crate::{Channels, Entrance, Keeping, serve_with};

/// A connection to a new server, whose clients follow what `script` tells,
/// that sent `request`.
async fn sent(script: &Script, request: &str) -> TcpStream {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let live = Some(Live::kept_by(script.clone()));
    let kept = (Arc::new(Channels::default()), Keeping::default(), live);
    let apps = Arc::new(Echo::default());
    drop(tokio::spawn(serve_with(
        Entrance::plain(listener),
        apps,
        kept,
    )));
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

/// What comes over `stream` until `end` does.
async fn read_to(stream: &mut TcpStream, end: &str) -> String {
    let mut read = Vec::new();
    while !read.ends_with(end.as_bytes()) {
        let mut byte = [0];
        let count = stream.read(&mut byte).await.unwrap();
        let so_far = String::from_utf8_lossy(&read);
        assert_eq!(count, 1, "it ended before {end:?}: {so_far}");
        read.push(byte[0]);
    }
    String::from_utf8(read).unwrap()
}

/// All that a server answers `request` with.
async fn answered(request: &str) -> String {
    let mut stream = sent(&Script::default(), request).await;
    let mut answer = String::new();
    let _length = stream.read_to_string(&mut answer).await.unwrap();
    answer
}

/// A `WebSocket` to follow what `script` tells.
async fn opened(script: &Script) -> WebSocketStream<TcpStream> {
    let request = "GET /_live HTTP/1.1\r\nhost: x\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-version: 13\r\n\r\n";
    let mut stream = sent(script, request).await;
    let head = read_to(&mut stream, "\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}

#[tokio::test]
async fn a_socket_takes_what_is_followed_and_tells_the_answers() {
    let script = Script::default();
    let mut socket = opened(&script).await;
    let follow = json!({"follow": "a", "path": "/games/site/a"});
    for _ in 0..2 {
        socket
            .send(Message::text(follow.to_string()))
            .await
            .unwrap();
        script.answer("a", &[]).await;
        let answer = text(&mut socket).await;
        assert!(
            answer.starts_with(r#"{"name":"a","status":200"#),
            "{answer}"
        );
        assert_eq!(text(&mut socket).await, r#"{"moment":9}"#);
    }
    let unknown = json!({"follow": "b", "path": "/gone/site/a"});
    socket
        .send(Message::text(unknown.to_string()))
        .await
        .unwrap();
    let ended = text(&mut socket).await;
    assert!(ended.starts_with(r#"{"ended":"b","status":404"#), "{ended}");
    let left = json!({"leave": "a"});
    socket.send(Message::text(left.to_string())).await.unwrap();
    socket
        .send(Message::text(unknown.to_string()))
        .await
        .unwrap();
    let _ended = text(&mut socket).await;
    let left = Act::Leave("a".to_owned());
    assert!(script.acts().contains(&left));
}

#[tokio::test]
async fn a_socket_that_says_what_is_no_message_is_closed() {
    for wrong in [Message::text("no"), Message::binary(b"no".to_vec())] {
        let mut socket = opened(&Script::default()).await;
        socket.send(wrong).await.unwrap();
        let Some(Ok(Message::Close(Some(closed)))) = socket.next().await else {
            panic!("it is not closed");
        };
        assert_eq!(closed.code, CloseCode::Policy);
        assert!(closed.reason.starts_with("a message is"), "{closed}");
    }
}

#[tokio::test]
async fn events_tell_the_same_without_a_socket() {
    let body = r#"{"follow": "/games/site/a", "path": "/games/site/a"}"#;
    let posted = format!(
        "POST /_live HTTP/1.1\r\nhost: x\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let gotten = "GET /_live?path=/games/site/a HTTP/1.1\r\nhost: x\r\n\r\n";
    for request in [gotten, &posted] {
        let script = Script::default();
        let mut stream = sent(&script, request).await;
        let head = read_to(&mut stream, "\r\n\r\n").await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("content-type: text/event-stream"), "{head}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        script.answer("/games/site/a", &[]).await;
        let told = read_to(&mut stream, "data: {\"moment\":9}\n\n").await;
        let answer = r#"data: {"name":"/games/site/a","status":200"#;
        assert!(told.contains(answer), "{told}");
        // More comes for as long as it is followed.
        script.answer("/games/site/a", &[]).await;
        let told = read_to(&mut stream, "data: {\"moment\":9}\n\n").await;
        assert!(told.contains(answer), "{told}");
    }
}

#[tokio::test]
async fn events_end_when_nothing_is_followed() {
    let end = "connection: close\r\n\r\n";
    let gone = format!("GET /_live?path=/gone/site/a HTTP/1.1\r\nhost: x\r\n{end}");
    let answer = answered(&gone).await;
    let ended = r#"data: {"ended":"/gone/site/a","status":404"#;
    assert!(answer.contains(ended), "{answer}");
}

#[tokio::test]
async fn what_asks_for_nothing_to_follow_is_refused() {
    for (request, status) in [
        ("GET /_live", 400),
        ("GET /_live?path=/a&other=1", 400),
        ("POST /_live", 400),
        ("DELETE /_live", 405),
        ("GET /_lives", 404),
    ] {
        let end = "connection: close\r\ncontent-length: 0\r\n\r\n";
        let request = format!("{request} HTTP/1.1\r\nhost: x\r\n{end}");
        let answer = answered(&request).await;
        let head = format!("HTTP/1.1 {status} ");
        assert!(answer.starts_with(&head), "{request}: {answer}");
        let (_, why) = answer.split_once("\r\n\r\n").unwrap();
        assert!(!why.is_empty(), "{answer}");
    }
}
