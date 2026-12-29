//! Where clients that speak HTTP come in: as they are, for a proxy in front of the server
//! or a machine's own use, or over TLS, as the edge that browsers reach.
//!
//! At the edge, they speak HTTP/2 or HTTP/1.1, as they agree on in the
//! handshake. A request in HTTP/2 is given the shape one in HTTP/1.1 has
//! before anything looks at it, so what a client signs, and what an app is
//! told, is the same in both. Nothing stands in front that says whom a
//! request comes from: what it says of that itself is dropped, and the server
//! says it, by the headers proxies do.
//!
//! Whoever connects there may be anyone, so a client has a while for the
//! handshake, and one that asks for nothing for a minute or two is let go:
//! its place is another's.

mod arriving;
mod asker;

use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{COOKIE, FORWARDED, HOST, HeaderMap, HeaderName, HeaderValue, LOCATION};
use hyper::http::uri::Authority;
use hyper::server::conn::{http1, http2};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode, Uri};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use oleaph_doors::{Door, Guest, Load};
use oleaph_tls::{Spoken, Tls, TlsStream};
use tokio::net::TcpListener;
use tokio::time::timeout;

pub use arriving::{Arriving, Unread};
pub use asker::Asker;

/// How long a client has to begin the handshake, and to end it. What it waits
/// for a certificate in between is not its fault.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a connection stays open that asks for nothing.
const IDLE: Duration = Duration::from_secs(60);
/// How long one does that may be a proxy's: longer than proxies keep a
/// connection they do not use, or one could send a request by it just as it
/// is closed. Also how long the head of a request may take there.
const IDLE_PLAIN: Duration = Duration::from_secs(180);
/// How often a connection over which nothing comes is asked whether the
/// client is still there, and how long it has to say so.
const ALIVE: Duration = Duration::from_secs(20);
/// How many requests a client may have open at once on one connection: as
/// few as RFC 9113 (6.5.2) finds enough, since each may hold a body.
const MOST_AT_ONCE: u32 = 100;
/// How much of the bodies of a connection's requests may be on the way, and
/// of one's: more than comes in a round trip across an ocean.
const WINDOW: u32 = 1 << 20;

/// The headers by which a proxy says whom a request comes from, and how it
/// came: what a client says there itself is not to be believed.
const ADDRESS: HeaderName = HeaderName::from_static("x-forwarded-for");
/// See [`ADDRESS`].
const SCHEME: HeaderName = HeaderName::from_static("x-forwarded-proto");
/// See [`ADDRESS`].
const REAL: HeaderName = HeaderName::from_static("x-real-ip");

/// The port browsers mean when an `https://` origin names none.
const HTTPS: u16 = 443;

/// The host a request to `uri` with `headers` names, as HTTP/2 does or
/// HTTP/1.1.
#[must_use]
pub fn host<'request>(uri: &'request Uri, headers: &'request HeaderMap) -> Option<&'request str> {
    uri.authority()
        .map(Authority::as_str)
        .or_else(|| headers.get(HOST).and_then(|host| host.to_str().ok()))
}

/// The path and query of `uri`.
#[must_use]
pub fn target_of(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |target| target.as_str())
}

/// What a request is answered with: nothing an answer comes to is no answer.
pub type Answered<B = Full<Bytes>> = Result<Response<B>, Infallible>;

/// Where the clients of a server come in.
#[derive(Debug)]
pub struct Entrance {
    door: Door,
    line: Line,
}

/// How they do.
#[derive(Debug)]
enum Line {
    /// As they are: anyone on the way can read along, or a proxy in front
    /// ends what is encrypted.
    Plain,
    /// Over TLS, with nothing in front.
    Edge(Tls),
}

impl Entrance {
    /// By `listener`, in HTTP/1.1 as it is. What a request says of whom it
    /// comes from is let be: a proxy may have said it.
    #[must_use]
    pub fn plain(listener: TcpListener) -> Self {
        Self {
            door: Door::new(listener),
            line: Line::Plain,
        }
    }

    /// By `listener`, over `tls` ([`Entrance::SPOKEN`]).
    #[must_use]
    pub fn edge(listener: TcpListener, tls: Tls) -> Self {
        Self {
            door: Door::new(listener),
            line: Line::Edge(tls),
        }
    }

    /// What is spoken over TLS, best first.
    pub const SPOKEN: &'static [Spoken] = &[Spoken::Http2, Spoken::Http1];

    /// Has `answer` answer each request of whoever comes in, for good.
    pub async fn each<F, B>(
        self,
        answer: impl Fn(Request<Arriving>) -> F + Clone + Send + Sync + 'static,
    ) -> Infallible
    where
        F: Future<Output = Answered<B>> + Send + 'static,
        B: Sent,
    {
        loop {
            let guest = self.door.next().await;
            let (answer, network) = (answer.clone(), guest.network());
            let asker = Asker::from(network);
            let answer = move |mut request: Request<Incoming>| {
                asker.asked();
                let _none = request.extensions_mut().insert(asker);
                answer(request.map(|body| Arriving::new(body, Load::from(network))))
            };
            match &self.line {
                Line::Plain => drop(tokio::spawn(async move {
                    // A connection that breaks ends; the others go on.
                    let _ended = http1(IDLE_PLAIN)
                        .serve_connection(TokioIo::new(guest), service_fn(answer))
                        .with_upgrades()
                        .await;
                })),
                Line::Edge(tls) => drop(tokio::spawn(admit(guest, tls.clone(), answer))),
            }
        }
    }
}

/// The body of an answer that can be sent.
pub trait Sent: Body<Data: Send, Error: std::error::Error + Send + Sync> + Send + 'static {}

impl<B> Sent for B
where
    B: Body + Send + 'static,
    B::Data: Send,
    B::Error: std::error::Error + Send + Sync,
{
}

/// What speaks HTTP/1.1 with a client, whose next request has `idle` to begin
/// and for its head to arrive.
fn http1(idle: Duration) -> http1::Builder {
    let mut speaking = http1::Builder::new();
    let _same = speaking.timer(TokioTimer::new()).header_read_timeout(idle);
    speaking
}

/// Has `answer` answer each request of `guest`, once it agreed with `tls` in
/// time how to speak.
async fn admit<F, B>(
    guest: Guest,
    tls: Tls,
    answer: impl Fn(Request<Incoming>) -> F + Send + 'static,
) where
    F: Future<Output = Answered<B>> + Send + 'static,
    B: Sent,
{
    let origin = guest.origin();
    if let Ok(stream) = agreed(guest, &tls).await {
        meet(stream, move |request| answer(settled(request, origin))).await;
    }
}

/// What is encrypted once `guest` agreed with `tls` in time.
async fn agreed(guest: Guest, tls: &Tls) -> io::Result<TlsStream<Guest>> {
    let greeted = timeout(HANDSHAKE, tls.greeted(guest)).await??;
    let greeted = greeted.certified().await;
    timeout(HANDSHAKE, greeted.agreed()).await?
}

/// Has `answer` answer each request that comes over `stream`, in what its
/// client said it speaks, until it leaves or asks for nothing for [`IDLE`].
async fn meet<F, B>(
    stream: TlsStream<Guest>,
    answer: impl Fn(Request<Incoming>) -> F + Send + 'static,
) where
    F: Future<Output = Answered<B>> + Send + 'static,
    B: Sent,
{
    if !oleaph_tls::is_agreed(&stream, Spoken::Http2) {
        let _ended = http1(IDLE)
            .serve_connection(TokioIo::new(stream), service_fn(answer))
            .with_upgrades()
            .await;
        return;
    }
    let asked = Arc::new(Asked::default());
    let counted = {
        let asked = Arc::clone(&asked);
        service_fn(move |request| {
            let open = Open::of(&asked);
            let answered = answer(request);
            async move {
                let answered = answered.await;
                drop(open);
                answered
            }
        })
    };
    let connection = http2::Builder::new(TokioExecutor::new())
        .timer(TokioTimer::new())
        .keep_alive_interval(ALIVE)
        .keep_alive_timeout(ALIVE)
        .max_concurrent_streams(MOST_AT_ONCE)
        .initial_connection_window_size(WINDOW)
        .initial_stream_window_size(WINDOW)
        .serve_connection(TokioIo::new(stream), counted);
    let mut connection = std::pin::pin!(connection);
    tokio::select! {
        _ended = &mut connection => return,
        () = asked.nothing_for(IDLE) => {}
    }
    // The client is told, and has as long to take what is still on its way.
    connection.as_mut().graceful_shutdown();
    let _ended = timeout(IDLE, connection).await;
}

/// What a connection's client asked for so far.
#[derive(Debug, Default)]
struct Asked {
    ever: AtomicUsize,
    open: AtomicUsize,
}

impl Asked {
    /// Ends once a client asked for nothing for `long`, and nothing it asked
    /// for is still to be answered: at most twice as long after it did.
    async fn nothing_for(&self, long: Duration) {
        let mut before = None;
        loop {
            let ever = self.ever.load(Ordering::Relaxed);
            if before == Some(ever) && self.open.load(Ordering::Relaxed) == 0 {
                return;
            }
            before = Some(ever);
            tokio::time::sleep(long).await;
        }
    }
}

/// A request that is still to be answered, until dropped: a client may give
/// it up.
#[derive(Debug)]
struct Open(Arc<Asked>);

impl Open {
    fn of(asked: &Arc<Asked>) -> Self {
        let _ever = asked.ever.fetch_add(1, Ordering::Relaxed);
        let _open = asked.open.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(asked))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _open = self.0.open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The `request` of a client that comes from `origin`, as HTTP/1.1 has it: its host
/// in the header, its target alone in the URI, and its cookies in one header
/// (RFC 9113, 8.2.3 and 8.3.1). It says whom it comes from as a proxy would.
fn settled<B>(mut request: Request<B>, origin: Option<IpAddr>) -> Request<B> {
    let named = host(request.uri(), request.headers()).map(HeaderValue::from_str);
    let named = named.and_then(Result::ok);
    let target = target_of(request.uri()).parse::<Uri>();
    if let (Some(authority), Ok(target)) = (named, target) {
        // The URI's goes before a header that says otherwise.
        let _header = request.headers_mut().insert(HOST, authority);
        *request.uri_mut() = target;
    }
    let headers = request.headers_mut();
    join_cookies(headers);
    for claimed in [FORWARDED, REAL, ADDRESS] {
        let _claimed = headers.remove(claimed);
    }
    let _claimed = headers.insert(SCHEME, HeaderValue::from_static("https"));
    let origin = origin.and_then(|origin| HeaderValue::from_str(&origin.to_string()).ok());
    if let Some(origin) = origin {
        let _none = headers.insert(ADDRESS, origin);
    }
    request
}

/// Puts the cookies of `headers` in one, if they came in several.
fn join_cookies(headers: &mut HeaderMap) {
    let crumbs = headers.get_all(COOKIE).iter().map(HeaderValue::as_bytes);
    let crumbs: Vec<_> = crumbs.collect();
    if crumbs.is_empty() {
        return;
    }
    if let Ok(joined) = HeaderValue::from_bytes(&crumbs.join(b"; ".as_slice())) {
        let _crumbs = headers.insert(COOKIE, joined);
    }
}

/// Sends whoever asks a server without TLS to the edge, where the same is
/// answered over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    /// The port of the edge, unless browsers mean it anyway.
    port: Option<u16>,
}

impl Moved {
    /// To the edge, which browsers reach by `port`: the one that `https://`
    /// means where none is named.
    #[must_use]
    pub fn to(port: Option<u16>) -> Self {
        Self {
            port: port.filter(|port| *port != HTTPS),
        }
    }

    /// Does so for everyone who comes by `listener`, for good.
    pub async fn serve(self, listener: TcpListener) -> Infallible {
        let moved = move |request: Request<Arriving>| {
            std::future::ready(Ok(self.answer(request.uri(), request.headers())))
        };
        Entrance::plain(listener).each(moved).await
    }

    /// Where a request for `uri` with `headers` goes. It is asked again there
    /// as it is: `308` lets no browser make a `GET` of another method.
    fn answer(self, uri: &Uri, headers: &HeaderMap) -> Response<Full<Bytes>> {
        let named = host(uri, headers).and_then(|host| host.parse::<Authority>().ok());
        let there = named.and_then(|named| {
            let there = format!("https://{}{self}{}", named.host(), target_of(uri));
            HeaderValue::from_str(&there).ok()
        });
        let mut response = Response::new(Full::default());
        *response.status_mut() = StatusCode::BAD_REQUEST;
        if let Some(there) = there {
            *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
            let _none = response.headers_mut().insert(LOCATION, there);
        }
        response
    }
}

impl fmt::Display for Moved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.port.map_or(Ok(()), |port| write!(f, ":{port}"))
    }
}

#[cfg(test)]
mod tests;
