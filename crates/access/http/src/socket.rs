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
//!
//! A client that signs what it says ([`speaker`]) is answered `101` before
//! the handler is asked, as only its first frame says who opens the
//! connection: a handler that refuses it closes the connection with `1008`,
//! as does a frame that does not check out. Each event is then a call by
//! who signed it, but `DISCONNECT`, which no one signs: a close without a
//! signature is one too.

mod channels;
mod events;
mod grip;
pub(crate) mod live;
mod speaker;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{
    CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue,
    SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL,
    SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper::{Method, Response, StatusCode, Uri};
use hyper_util::rt::TokioIo;
use oleaph_crypto::Trust;
use oleaph_doors::listening::Heard;
use oleaph_shard::SpaceId;
pub use oleaph_storage::CONNECTION_ID as ID;
use oleaph_storage::{Call, Deadline, Interpreted};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use self::channels::Ears;
use self::events::{EVENTS, Event};
use self::grip::{Control, Grip, Said};
use self::speaker::{Speaker, Told, Unheard};
use crate::answer::Answer;
use crate::asked::numbered::called;
use crate::asked::rates::Tab;
use crate::asked::{Channel, Visit};
use crate::{Apps, MOST_MESSAGE};
use oleaph_edge::{Asker, target_of};

pub use self::channels::Channels;
pub use self::speaker::{SIGNED, Speaking};
pub use oleaph_doors::listening::Relay;

/// How long a client that signs what it says has to send its first frame.
const TO_SPEAK: Duration = Duration::from_secs(10);

/// The most bytes a frame may hold besides what it says: its signature, and
/// for the first its chain.
const MOST_SIGNATURE: usize = 1 << 16;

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

/// A request to open a WebSocket.
#[derive(Debug)]
struct Upgrading {
    /// What the client is answered with, the hash of its key.
    accept: HeaderValue,
}

impl Upgrading {
    /// That of `method` with `headers`, if it is a `GET` that asks for one of
    /// the version this speaks.
    fn of(method: &Method, headers: &HeaderMap) -> Option<Self> {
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

    fn into_accept(self) -> HeaderValue {
        self.accept
    }
}

/// Whether the header `name` of `headers` lists `word`.
fn says(headers: &HeaderMap, name: HeaderName, word: &str) -> bool {
    headers.get_all(name).iter().any(|value| lists(value, word))
}

/// A request to open a WebSocket to an app's handler.
#[derive(Debug)]
pub(crate) struct Opening {
    /// What the client is answered with, the hash of its key.
    accept: HeaderValue,
    /// What it asks for, with the connection's name.
    asking: Asking,
    /// What it is opened to, its host and its path and query, when the
    /// client signs what it says.
    signed: Option<(Box<str>, Box<str>)>,
    /// The connection, once the client has its answer.
    upgrade: OnUpgrade,
}

/// How each event of a connection is asked of the handler.
#[derive(Debug, Clone)]
struct Asking {
    space: SpaceId,
    visit: Visit,
    /// The opening request's headers, but those of the upgrade, with the
    /// connection's name and the type of the body.
    headers: HeaderMap,
    whom: Asker,
    /// Who pays for what the events of the connection burn.
    tab: Tab,
}

impl Opening {
    /// The opening `headers` ask for of `uri`, of `visit` on `space`,
    /// if they ask to upgrade a `GET` to a WebSocket of the version this
    /// speaks.
    pub(crate) fn of(
        (method, uri, headers): (&Method, &Uri, &HeaderMap),
        (space, visit): (SpaceId, &Visit),
        (upgrade, whom, tab): (OnUpgrade, Asker, Tab),
    ) -> Option<Self> {
        let accept = Upgrading::of(method, headers)?.into_accept();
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
        let signed = says(headers, SEC_WEBSOCKET_PROTOCOL, SIGNED).then(|| {
            let host = oleaph_edge::host(uri, headers).unwrap_or_default();
            (host.into(), target_of(uri).into())
        });
        Some(Self {
            signed,
            accept,
            asking: Asking {
                space,
                visit: visit.clone(),
                headers: asked,
                whom,
                tab,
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
        if let Some(line) = self.signed {
            return Self::open_signed(
                (self.asking, self.accept, self.upgrade),
                line,
                (apps, channels),
            );
        }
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
        let mut ears = channels.ears();
        // Before the client is answered: what is published once it knows
        // that the connection is open reaches it.
        let after = asking.heeded(grip.as_ref(), &mut ears, after);
        drop(tokio::spawn(async move {
            if let Ok(upgraded) = upgrade.await {
                let mut kept = Kept::new(socket(upgraded, MOST_MESSAGE).await, ears, grip);
                kept.keep(apps.as_ref(), &asking, after).await;
            }
        }));
        switching(self.accept)
    }

    /// Answers `101`, and asks the handler of `apps` on a task of its own,
    /// once the client says who opens the connection to `line`.
    fn open_signed<A: Apps>(
        (mut asking, accept, upgrade): (Asking, HeaderValue, OnUpgrade),
        line: (Box<str>, Box<str>),
        (apps, channels): (Arc<A>, &Arc<Channels>),
    ) -> Response<Full<Bytes>> {
        let ears = channels.ears();
        drop(tokio::spawn(async move {
            let Ok(upgraded) = upgrade.await else {
                return;
            };
            let socket = socket(upgraded, MOST_MESSAGE.saturating_add(MOST_SIGNATURE)).await;
            let mut kept = Kept::new(socket, ears, None);
            kept.keep_signed(apps.as_ref(), &mut asking, line).await;
        }));
        let mut response = switching(accept);
        let _none = response
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(SIGNED));
        response
    }
}

/// The answer that opens a connection, `accept` the hash of its key.
fn switching(accept: HeaderValue) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let answering = response.headers_mut();
    for (name, value) in [
        (UPGRADE, HeaderValue::from_static("websocket")),
        (CONNECTION, HeaderValue::from_static("Upgrade")),
        (SEC_WEBSOCKET_ACCEPT, accept),
    ] {
        let _none = answering.insert(name, value);
    }
    response
}

/// The node's side of the connection `upgraded` is, whose messages hold
/// `most` bytes at most.
async fn socket(upgraded: Upgraded, most: usize) -> WebSocketStream<TokioIo<Upgraded>> {
    let config = WebSocketConfig::default().max_message_size(Some(most));
    WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await
}

/// The headers and the events a handler answers with, or the answer that
/// ends the connection.
type Answered = Result<(Vec<oleaph_storage::Header>, Vec<Event>), Answer>;

/// What a connection does after an event the handler answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Going {
    /// It stays open.
    On,
    /// It is closed.
    Closed,
}

impl Asking {
    /// Why the connection is to close, now that a frame was `unheard`.
    fn unheard(&self, unheard: Unheard) -> String {
        if matches!(unheard, Unheard::Forged(_)) {
            self.whom.failed();
        }
        unheard.to_string()
    }

    /// `happened`, unless whoever pays for what the handler burns has no fuel
    /// left. It is told that the connection ends, all the same.
    fn afforded(&self, happened: Happened) -> Happened {
        let event = match &happened {
            Happened::Told(event) => event,
            Happened::Signed(told) => told.event(),
            Happened::Nothing | Happened::Broken(_) => return happened,
        };
        match self.tab.left() {
            Err(_) if after(event) == Going::On => Happened::Broken(Unheard::Spent),
            Ok(()) | Err(_) => happened,
        }
    }

    /// What the handler answers `events` with, which the node tells it.
    async fn ask(&self, apps: &impl Apps, events: &[Event]) -> Answered {
        let call = self
            .visit
            .clone()
            .call(&Method::POST, &self.headers, events::encode(events))
            .map_err(Answer::unasked)?;
        self.call(apps, call).await
    }

    /// What the handler answers `told` with, which the connection's owner
    /// signed.
    async fn tell(&self, apps: &impl Apps, told: Told) -> Answered {
        let (headers, body, signing) = told.into_request(&self.headers);
        let witness = apps.witness(self.space);
        let call = self
            .visit
            .clone()
            .signed((&Method::POST, &headers), body, (Some(signing), witness))
            .map_err(Answer::unasked)?;
        self.call(apps, call).await
    }

    /// What the handler answers `call` with.
    async fn call(&self, apps: &impl Apps, call: Call) -> Answered {
        let (request, called) = called(apps, (self.space, call), &self.tab).await;
        let refused = |answered| Err(Answer::visited((request, answered)));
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

    /// Does what the control messages among `events` say, if the handler
    /// speaks `grip`: `ears` listen and publish as they do. What is left is
    /// the client's.
    fn heeded(&self, grip: Option<&Grip>, ears: &mut Ears, events: Vec<Event>) -> Vec<Event> {
        let Some(grip) = grip else {
            return events;
        };
        let mut left = Vec::with_capacity(events.len());
        for event in events {
            let Event::Text(text) = event else {
                left.push(event);
                continue;
            };
            match grip.read(&text) {
                Said::Message(message) => left.push(Event::Text(message)),
                Said::Control(control) => self.control(ears, control),
                Said::Nothing => {}
            }
        }
        left
    }

    /// Does what `control` says with `ears`.
    fn control(&self, ears: &mut Ears, control: Control) {
        match control {
            Control::Subscribe { channel } => ears.listen(self.channel(&channel)),
            Control::Unsubscribe { channel } => ears.leave(&self.channel(&channel)),
            Control::Publish(published) => {
                if let (channel, Some(message)) = published.into_parts() {
                    ears.publish(&self.channel(&channel), &Arc::new(message));
                }
            }
            Control::Other => {}
        }
    }

    /// The channel `name` of the app the connection is to.
    fn channel(&self, name: &str) -> Channel {
        self.visit.channel(self.space, name)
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
    /// Its client, if it signs what it says.
    speaker: Option<Speaker>,
}

/// What a client's message comes to.
enum Happened {
    /// The handler is told of this, by the node.
    Told(Event),
    /// The handler is told of this, by the client.
    Signed(Box<Told>),
    /// The handler is told of nothing.
    Nothing,
    /// The client broke its subprotocol: why.
    Broken(Unheard),
}

impl<S> Kept<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    const fn new(socket: WebSocketStream<S>, ears: Ears, grip: Option<Grip>) -> Self {
        Self {
            socket,
            grip,
            ears,
            speaker: None,
        }
    }

    /// Hears from the client's first frame who opens the connection to
    /// `line`, and keeps it open, as [`Kept::keep`] does, if the handler
    /// accepts it from them.
    async fn keep_signed(
        &mut self,
        apps: &impl Apps,
        asking: &mut Asking,
        line: (Box<str>, Box<str>),
    ) {
        let frame = match tokio::time::timeout(TO_SPEAK, self.socket.next()).await {
            Ok(Some(Ok(Message::Binary(frame)))) => frame,
            Ok(Some(Ok(_))) | Err(_) => {
                let why = "the first frame says who opens the connection";
                let _closed = self.fail(CloseCode::Policy, why).await;
                return;
            }
            Ok(Some(Err(_)) | None) => return,
        };
        let (speaker, told) = match Speaker::opening(line, &frame, checking(apps)) {
            Ok(opening) => opening,
            Err(unheard) => {
                let _closed = self.fail(CloseCode::Policy, &asking.unheard(unheard)).await;
                return;
            }
        };
        speaker.name(&mut asking.headers);
        self.speaker = Some(speaker);
        let answered = asking.tell(apps, told).await.ok();
        let accepted = answered
            .as_ref()
            .and_then(|(headers, events)| Some((headers, events.split_first()?)));
        let Some((headers, (Event::Open, after))) = accepted else {
            let why = "the app did not accept the WebSocket";
            let _closed = self.fail(CloseCode::Policy, why).await;
            return;
        };
        self.grip = Grip::of(headers);
        let after = asking.heeded(self.grip.as_ref(), &mut self.ears, after.to_vec());
        self.keep(apps, asking, after).await;
    }

    /// What `message` comes to, checked as `apps` says.
    fn happened(&mut self, apps: &impl Apps, message: Message) -> Happened {
        match (message, &mut self.speaker) {
            (Message::Binary(frame), Some(speaker)) => match speaker.hear(&frame, checking(apps)) {
                Ok(told) => Happened::Signed(Box::new(told)),
                Err(unheard) => Happened::Broken(unheard),
            },
            (Message::Text(_), Some(_)) => Happened::Broken(Unheard::Malformed),
            // Its owner did not sign it, so it only ended.
            (Message::Close(_), Some(_)) => Happened::Told(Event::Disconnect),
            (Message::Text(text), None) => Happened::Told(Event::Text(text.as_bytes().to_vec())),
            (Message::Binary(bytes), None) => Happened::Told(Event::Binary(bytes.to_vec())),
            (Message::Close(frame), None) => Happened::Told(Event::Close(closing(frame))),
            // The socket answers pings itself.
            (Message::Ping(_) | Message::Pong(_) | Message::Frame(_), _) => Happened::Nothing,
        }
    }

    /// Keeps the connection open: sends it `events`, which were
    /// [heeded](Asking::heeded), first, then asks the handler about each message the client sends, and sends it what is
    /// published on the channels it listens on, until either side closes
    /// it.
    async fn keep(&mut self, apps: &impl Apps, asking: &Asking, events: Vec<Event>) {
        if self.send(events).await == Going::Closed {
            return;
        }
        loop {
            let received = tokio::select! {
                received = self.socket.next() => received,
                heard = self.ears.hear() => {
                    let going = match heard {
                        Heard::Message(message) => self.send_one(Event::clone(&message)).await,
                        Heard::Cut => self.fail(CloseCode::Error, "the connection fell too far behind").await,
                    };
                    if going == Going::Closed {
                        let _told = asking.ask(apps, &[Event::Disconnect]).await;
                        return;
                    }
                    continue;
                }
            };
            let Some(Ok(message)) = received else {
                let _told = asking.ask(apps, &[Event::Disconnect]).await;
                return;
            };
            let happened = self.happened(apps, message);
            let (after, answered) = match asking.afforded(happened) {
                Happened::Told(event) => (after(&event), asking.ask(apps, &[event]).await),
                Happened::Signed(told) => (after(told.event()), asking.tell(apps, *told).await),
                Happened::Nothing => continue,
                Happened::Broken(unheard) => {
                    let _closed = self.fail(CloseCode::Policy, &asking.unheard(unheard)).await;
                    let _told = asking.ask(apps, &[Event::Disconnect]).await;
                    return;
                }
            };
            let going = match answered {
                Ok((_, answered)) => {
                    let left = asking.heeded(self.grip.as_ref(), &mut self.ears, answered);
                    self.send(left).await
                }
                Err(_) => self.fail(CloseCode::Error, "the app did not answer").await,
            };
            if after == Going::Closed || going == Going::Closed {
                let _closed = self.socket.close(None).await;
                // The close the socket answers a client's close with.
                let _flushed = self.socket.flush().await;
                return;
            }
        }
    }

    /// Closes the connection with `code`, for `why`.
    async fn fail(&mut self, code: CloseCode, why: &str) -> Going {
        let frame = CloseFrame {
            code,
            reason: why.into(),
        };
        let _sent = self.socket.close(Some(frame)).await;
        Going::Closed
    }

    /// Sends the client `events`: whether the connection is still open after
    /// them.
    async fn send(&mut self, events: Vec<Event>) -> Going {
        for event in events {
            if self.send_one(event).await == Going::Closed {
                return Going::Closed;
            }
        }
        Going::On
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

/// Whether the connection stays open once the client's `event` is answered.
const fn after(event: &Event) -> Going {
    match event {
        Event::Close(_) | Event::Disconnect => Going::Closed,
        Event::Open | Event::Text(_) | Event::Binary(_) | Event::Ping(_) | Event::Pong(_) => {
            Going::On
        }
    }
}

/// When it is, and what `apps` checks signatures with.
fn checking(apps: &impl Apps) -> (Deadline, &Trust) {
    (Deadline::of(apps.now()), apps.trust())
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
