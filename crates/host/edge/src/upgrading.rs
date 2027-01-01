//! Connections that become `WebSockets`.

use base64::Engine as _;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{
    CONNECTION, HeaderMap, HeaderName, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::upgrade::Upgraded;
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

/// What the key a client sends is hashed with, as RFC 6455 says.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// A request to open a WebSocket.
#[derive(Debug)]
pub struct Upgrading {
    /// What the client is answered with, the hash of its key.
    accept: HeaderValue,
}

impl Upgrading {
    /// That of `method` with `headers`, if it is a `GET` that asks for one of
    /// the version this speaks.
    #[must_use]
    pub fn of(method: &Method, headers: &HeaderMap) -> Option<Self> {
        let is_wanted = method == Method::GET
            && says(headers, UPGRADE, "websocket")
            && says(headers, CONNECTION, "upgrade")
            && headers
                .get(SEC_WEBSOCKET_VERSION)
                .is_some_and(|version| version == "13");
        let key = headers.get(SEC_WEBSOCKET_KEY).filter(|_| is_wanted)?;
        let mut hashed = sha1_smol::Sha1::new();
        hashed.update(key.as_bytes());
        hashed.update(GUID.as_bytes());
        let accept = base64::engine::general_purpose::STANDARD.encode(hashed.digest().bytes());
        let accept = HeaderValue::from_str(&accept).ok()?;
        Some(Self { accept })
    }

    /// What says that the connection is a WebSocket from now on.
    #[must_use]
    pub fn switching(self) -> Response<Full<Bytes>> {
        let mut response = Response::new(Full::new(Bytes::new()));
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let answering = response.headers_mut();
        for (name, value) in [
            (UPGRADE, HeaderValue::from_static("websocket")),
            (CONNECTION, HeaderValue::from_static("Upgrade")),
            (SEC_WEBSOCKET_ACCEPT, self.accept),
        ] {
            let _none = answering.insert(name, value);
        }
        response
    }
}

/// Whether the header `name` of `headers` lists `word`.
#[must_use]
pub fn says(headers: &HeaderMap, name: HeaderName, word: &str) -> bool {
    headers.get_all(name).iter().any(|value| lists(value, word))
}

/// Whether `value`, a list of words split by commas, holds `word`, in any
/// case.
fn lists(value: &HeaderValue, word: &str) -> bool {
    value.to_str().is_ok_and(|value| {
        value
            .split(',')
            .any(|one| one.trim().eq_ignore_ascii_case(word))
    })
}

/// The node's side of the connection `upgraded` is, whose messages hold
/// `most` bytes at most.
pub async fn socket(upgraded: Upgraded, most: usize) -> WebSocketStream<TokioIo<Upgraded>> {
    let config = WebSocketConfig::default().max_message_size(Some(most));
    WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await
}
