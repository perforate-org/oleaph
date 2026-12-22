//! `WebSockets` to an app's HTTP handler, as `WebSocket-over-HTTP` (Pushpin's
//! protocol): the node keeps the connection, and the handler is asked once
//! for each thing that happens on it.
//!
//! A `GET` to an app's path that asks to upgrade to a WebSocket is first
//! asked of the handler as an update, a `POST` of the event `OPEN`
//! ([`events`]), with the request's headers, [`ID`] naming the connection
//! and `Content-Type: application/websocket-events`. A response of `200`
//! whose events begin with `OPEN` accepts it: the node answers `101` and
//! sends the client the events after it. Any other response is the
//! client's answer, and no connection opens.
//!
//! Each message the client sends is then asked of the handler the same
//! way, alone and in order, and the events of each response are sent to
//! the client: `TEXT` and `BINARY` as messages, `PING` and `PONG`, and
//! `CLOSE` closes it, as does `DISCONNECT` without a word. A close from the
//! client is asked as `CLOSE`, and a connection that drops as `DISCONNECT`.
//! A response that is not of events, or a call that fails, closes the
//! connection with `1011`.
//!
//! A handler that accepts a connection with GRIP ([`grip`]) also tells
//! the node which channels of its app the connection listens on, and
//! publishes messages on them ([`channels`]), which the node sends to
//! each connection that listens.
//!
//! Only the node tells a handler of events: a client's request that
//! claims to is refused ([`claims_events`]), so a handler may trust
//! [`ID`].

mod channels;
mod events;
mod grip;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{
    CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue,
    SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL,
    SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use oleaph_shard::NamespaceId;
use oleaph_storage::Interpreted;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use self::channels::{Ears, Heard};
use self::events::{EVENTS, Event};
use self::grip::{Control, Grip, Said};
use crate::answer::Answer;
use crate::asked::Channel;
use crate::asked::Visit;
use crate::{Apps, MOST_BODY};

pub use self::channels::{Channels, Relay};

/// The header that names a connection to the handler, the same in each
/// request about it.
pub const ID: &str = "connection-id";

/// What the key a client sends is hashed with, as RFC 6455 says.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Connections opened in this process, which each connection's name
/// counts.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// Whether a client's request with `headers` claims to tell of a
/// WebSocket's events, which only the node does: it names a connection,
/// or says its body is of events.
pub(crate) fn claims_events(headers: &HeaderMap) -> bool {
    headers.contains_key(ID)
        || headers
            .get_all(CONTENT_TYPE)
            .iter()
            .any(|kind| of_events(kind.as_bytes()))
}

/// Whether `kind`, a `Content-Type`, is of a body of events.
fn of_events(kind: &[u8]) -> bool {
    kind.split(|&byte| byte == b';')
        .next()
        .is_some_and(|kind| kind.trim_ascii().eq_ignore_ascii_case(EVENTS.as_bytes()))
}

/// A request to open a WebSocket to an app's handler.
#[derive(Debug)]
pub(crate) struct Opening {
    /// What the client is answered with, the hash of its key.
    accept: HeaderValue,
    /// What it asks for, with the connection's name.
    asking: Asking,
    /// The connection, once the client has its answer.
    upgrade: OnUpgrade,
}

/// How each event of a connection is asked of the handler.
#[derive(Debug, Clone)]
struct Asking {
    namespace: NamespaceId,
    visit: Visit,
    /// The opening request's headers, but those of the upgrade, with the
    /// connection's name and the type of the body.
    headers: HeaderMap,
}

impl Opening {
    /// The opening `headers` ask for, of `visit` on `namespace`, if they
    /// ask to upgrade a `GET` to a WebSocket of the version this speaks.
    pub(crate) fn of(
        (method, headers): (&Method, &HeaderMap),
        (namespace, visit): (NamespaceId, &Visit),
        upgrade: OnUpgrade,
    ) -> Option<Self> {
        let says = |name: HeaderName, word: &str| {
            headers.get_all(name).iter().any(|value| lists(value, word))
        };
        let wanted = method == Method::GET
            && says(UPGRADE, "websocket")
            && says(CONNECTION, "upgrade")
            && headers
                .get(SEC_WEBSOCKET_VERSION)
                .is_some_and(|version| version == "13");
        let key = headers.get(SEC_WEBSOCKET_KEY).filter(|_| wanted)?;
        let mut hashed = sha1_smol::Sha1::new();
        hashed.update(key.as_bytes());
        hashed.update(GUID.as_bytes());
        let accept = base64::engine::general_purpose::STANDARD.encode(hashed.digest().bytes());
        let mut asked = headers.clone();
        for upgrading in [
            CONNECTION,
            UPGRADE,
            CONTENT_LENGTH,
            SEC_WEBSOCKET_KEY,
            SEC_WEBSOCKET_VERSION,
            SEC_WEBSOCKET_EXTENSIONS,
            SEC_WEBSOCKET_PROTOCOL,
        ] {
            let _gone = asked.remove(upgrading);
        }
        let _untyped = asked.insert(CONTENT_TYPE, HeaderValue::from_static(EVENTS));
        let _unnamed = asked.insert(HeaderName::from_static(ID), named());
        Some(Self {
            accept: HeaderValue::from_str(&accept).ok()?,
            asking: Asking {
                namespace,
                visit: visit.clone(),
                headers: asked,
            },
            upgrade,
        })
    }

    /// Asks the handler of `apps` whether it accepts the connection: if it
    /// does, answers `101` and keeps the connection on a task of its own.
    pub(crate) async fn open<A: Apps>(
        self,
        apps: Arc<A>,
        channels: &Arc<Channels>,
    ) -> Response<Full<Bytes>> {
        let (headers, events) = match self.asking.ask(apps.as_ref(), &[Event::Open]).await {
            Ok(answered) => answered,
            Err(answer) => return answer.into_response(),
        };
        let Some((Event::Open, after)) = events.split_first() else {
            return Answer::refused_socket().into_response();
        };
        let after = after.to_vec();
        let (asking, upgrade) = (self.asking, self.upgrade);
        let grip = Grip::of(&headers);
        let ears = channels.ears();
        drop(tokio::spawn(async move {
            if let Ok(upgraded) = upgrade.await {
                let config = WebSocketConfig::default().max_message_size(Some(MOST_BODY));
                let socket = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgraded),
                    Role::Server,
                    Some(config),
                )
                .await;
                let mut kept = Kept { socket, grip, ears };
                kept.keep(apps.as_ref(), &asking, after).await;
            }
        }));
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

/// What a connection does after an event the handler answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Going {
    /// It stays open.
    On,
    /// It is closed.
    Closed,
}

impl Asking {
    /// The headers and the events the handler answers `events` with, or
    /// the answer that ends the connection.
    async fn ask(
        &self,
        apps: &impl Apps,
        events: &[Event],
    ) -> Result<(Vec<oleaph_storage::Header>, Vec<Event>), Answer> {
        let call = self
            .visit
            .clone()
            .call(&Method::POST, &self.headers, events::encode(events))
            .map_err(Answer::unasked)?;
        let called = apps.call(self.namespace, call).await;
        let refused = |answered| Err(Answer::visited(answered));
        let Ok(Interpreted::Replied(reply)) = &called else {
            return refused(called);
        };
        let Ok((200, headers, body)) = oleaph_storage::Response::try_from(reply.as_slice())
            .map(oleaph_storage::Response::into_parts)
        else {
            return refused(called);
        };
        let answers_events = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case(CONTENT_TYPE.as_str()) && of_events(value)
        });
        if !answers_events {
            return refused(called);
        }
        let answered = events::decode(&body).map_err(|_| Answer::malformed_events())?;
        Ok((headers, answered))
    }

    /// The channel `name` of the app the connection is to.
    fn channel(&self, name: &str) -> Channel {
        self.visit.channel(self.namespace, name)
    }
}

/// A connection the node keeps for an app's handler.
#[derive(Debug)]
struct Kept<S> {
    socket: WebSocketStream<S>,
    /// How the handler speaks GRIP, if it does.
    grip: Option<Grip>,
    /// The channels the connection listens on.
    ears: Ears,
}

impl<S> Kept<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    /// Keeps the connection open: sends it `events` first, then asks the
    /// handler about each message the client sends, and sends it what is
    /// published on the channels it listens on, until either side closes
    /// it.
    async fn keep(&mut self, apps: &impl Apps, asking: &Asking, events: Vec<Event>) {
        if self.send(asking, events).await == Going::Closed {
            return;
        }
        loop {
            let received = tokio::select! {
                received = self.socket.next() => received,
                heard = self.ears.hear() => {
                    let going = match heard {
                        Heard::Message(message) => self.send_one(Event::clone(&message)).await,
                        Heard::Cut => self.fail("the connection fell too far behind").await,
                    };
                    if going == Going::Closed {
                        let _told = asking.ask(apps, &[Event::Disconnect]).await;
                        return;
                    }
                    continue;
                }
            };
            let event = match received {
                Some(Ok(Message::Text(text))) => Event::Text(text.as_bytes().to_vec()),
                Some(Ok(Message::Binary(bytes))) => Event::Binary(bytes.to_vec()),
                Some(Ok(Message::Close(frame))) => Event::Close(closing(frame)),
                // The socket answers pings itself.
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Err(_)) | None => {
                    let _told = asking.ask(apps, &[Event::Disconnect]).await;
                    return;
                }
            };
            let closing = matches!(event, Event::Close(_));
            let going = match asking.ask(apps, &[event]).await {
                Ok((_, answered)) => self.send(asking, answered).await,
                Err(_) => self.fail("the app did not answer").await,
            };
            if closing || going == Going::Closed {
                let _closed = self.socket.close(None).await;
                // The close the socket answers a client's close with.
                let _flushed = self.socket.flush().await;
                return;
            }
        }
    }

    /// Closes the connection with `1011`, for `why`.
    async fn fail(&mut self, why: &'static str) -> Going {
        let frame = CloseFrame {
            code: CloseCode::Error,
            reason: why.into(),
        };
        let _sent = self.socket.close(Some(frame)).await;
        Going::Closed
    }

    /// Does what the handler's `events` say: sends the client its
    /// messages, and, if it speaks GRIP, listens and publishes as its
    /// control messages say. Whether the connection is still open after
    /// them.
    async fn send(&mut self, asking: &Asking, events: Vec<Event>) -> Going {
        for event in events {
            let event = match (&self.grip, event) {
                (Some(grip), Event::Text(text)) => match grip.read(&text) {
                    Said::Message(message) => Event::Text(message),
                    Said::Control(control) => {
                        self.control(asking, control);
                        continue;
                    }
                    Said::Nothing => continue,
                },
                (_, event) => event,
            };
            if self.send_one(event).await == Going::Closed {
                return Going::Closed;
            }
        }
        Going::On
    }

    /// Does what `control` says.
    fn control(&mut self, asking: &Asking, control: Control) {
        match control {
            Control::Subscribe { channel } => self.ears.listen(asking.channel(&channel)),
            Control::Unsubscribe { channel } => self.ears.leave(&asking.channel(&channel)),
            Control::Publish(published) => {
                if let (channel, Some(message)) = published.into_parts() {
                    self.ears
                        .publish(&asking.channel(&channel), &Arc::new(message));
                }
            }
            Control::Other => {}
        }
    }

    /// Sends `event` on the connection: whether it is still open after it.
    async fn send_one(&mut self, event: Event) -> Going {
        let message = match event {
            Event::Text(text) => String::from_utf8(text).map_or_else(
                |_| {
                    Message::Close(Some(CloseFrame {
                        code: CloseCode::Error,
                        reason: "the app sent text that is not UTF-8".into(),
                    }))
                },
                |text| Message::Text(text.into()),
            ),
            Event::Binary(bytes) => Message::Binary(bytes.into()),
            Event::Ping(bytes) => Message::Ping(bytes.into()),
            Event::Pong(bytes) => Message::Pong(bytes.into()),
            Event::Close(content) => Message::Close(closed(&content)),
            Event::Disconnect => return Going::Closed,
            Event::Open => return Going::On,
        };
        let closes = matches!(message, Message::Close(_));
        if self.socket.send(message).await.is_err() || closes {
            return Going::Closed;
        }
        Going::On
    }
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

/// The content of a `CLOSE` event for `frame`: its code, big-endian, then
/// its reason.
fn closing(frame: Option<CloseFrame>) -> Vec<u8> {
    frame.map_or_else(Vec::new, |frame| {
        let mut content = u16::from(frame.code).to_be_bytes().to_vec();
        content.extend_from_slice(frame.reason.as_bytes());
        content
    })
}

/// The close frame a `CLOSE` event's `content` stands for.
fn closed(content: &[u8]) -> Option<CloseFrame> {
    let (code, reason) = content.split_first_chunk::<2>()?;
    Some(CloseFrame {
        code: CloseCode::from(u16::from_be_bytes(*code)),
        reason: String::from_utf8_lossy(reason).into_owned().into(),
    })
}

/// A name for a new connection: unlike any other this process opened, and
/// unlike those of other processes but by chance.
fn named() -> HeaderValue {
    let count = OPENED.fetch_add(1, Ordering::Relaxed);
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let mut hashed = sha1_smol::Sha1::new();
    hashed.update(&since.to_be_bytes());
    hashed.update(&count.to_be_bytes());
    hashed.update(&std::process::id().to_be_bytes());
    let name = hashed.digest().to_string();
    HeaderValue::from_str(name.get(..32).unwrap_or(&name)).unwrap_or(HeaderValue::from_static("0"))
}
