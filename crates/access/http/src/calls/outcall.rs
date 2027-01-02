//! Sending what an app asked for: an outcall goes to its server over HTTP
//! or HTTPS, and what came back, or why nothing did, goes to the app.
//!
//! Only places the space names are called. A host is looked up here,
//! and a name that points inside a private network, at this machine or
//! at another reserved address is refused, so that an app cannot reach
//! what the node can but the world cannot: only a place named by its
//! address may be such an address, and not even that where the space is not of
//! those who run the node ([`Allowed`]). Each request carries a name of its
//! own as its `Idempotency-Key`, unless the app gave it one: a new leader may
//! send it again.
//!
//! What an app asks a model goes to the server that the node reaches it at
//! ([`Models`]), which may lie anywhere: those who run the node named it.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{HOST, HeaderName, HeaderValue};
use hyper::{Method as Verb, Request, Uri};
use hyper_util::rt::TokioIo;
use oleaph_storage::{
    Destinations, Fetched, Header, MODELS, Method, Request as Asked, Response, Unanswered,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;

mod models;

use self::models::Routed;
pub use self::models::{BadModels, Models};

/// Where the apps of a space may call out to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    places: Destinations,
    by: By,
}

/// Who named the places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// Those who run the node: they may name a place inside their network.
    Host,
    /// Anyone, who has a space on it.
    Guest,
}

impl Allowed {
    /// `places`, which those who run the node named.
    #[must_use]
    pub const fn by_host(places: Destinations) -> Self {
        Self {
            places,
            by: By::Host,
        }
    }

    /// `places`, which someone named who shares the node with others: of these
    /// only what the world reaches, at the port of a web server.
    #[must_use]
    pub const fn by_guest(places: Destinations) -> Self {
        Self {
            places,
            by: By::Guest,
        }
    }

    /// Whether one of the places is that of models. One who shares the node
    /// with others has none of its models.
    fn admits_models(&self) -> bool {
        self.by == By::Host
            && self
                .places
                .admitting(MODELS, Secure::Plain.port())
                .is_some()
    }

    /// The addresses to call `host` on `port` at: of those it resolves to, the
    /// ones that one of the places admits.
    async fn vetted(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, Unanswered> {
        let destination = self.places.admitting(host, port);
        let destination = destination.ok_or(Unanswered::Forbidden)?;
        let named = match self.by {
            By::Host => destination.address(),
            By::Guest if is_of_the_web(port) => None,
            By::Guest => return Err(Unanswered::Forbidden),
        };
        let mut addrs = found(host, port).await?;
        addrs.retain(|addr| is_public(addr.ip()) || named == Some(addr.ip()));
        if addrs.is_empty() {
            return Err(Unanswered::Forbidden);
        }
        Ok(addrs)
    }
}

/// The addresses that `host` resolves to, one at least, with `port`.
async fn found(host: &str, port: u16) -> Result<Vec<SocketAddr>, Unanswered> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let found = tokio::net::lookup_host((bare, port)).await;
    let found: Vec<_> = found.map_err(|_| Unanswered::Failed)?.collect();
    if found.is_empty() {
        return Err(Unanswered::Failed);
    }
    Ok(found)
}

/// Whether web servers listen on `port`: not those of mail and the like, which
/// lie below 1024 with theirs.
const fn is_of_the_web(port: u16) -> bool {
    matches!(port, 80 | 443 | 1024..)
}

/// The header that tells a server which requests are the same one.
const IDEMPOTENCY_KEY: &str = "idempotency-key";

/// Sends outcalls: see the module docs.
#[derive(Clone)]
pub struct Sender {
    tls: TlsConnector,
    models: Arc<Models>,
    /// How long it waits for an answer, if not as long as whom it asks may
    /// take.
    patience: Option<Duration>,
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender")
            .field("models", &self.models)
            .field("patience", &self.patience)
            .finish_non_exhaustive()
    }
}

/// Why a [`Sender`] could not be made.
#[derive(Debug, thiserror::Error)]
#[error("TLS refused its configuration: {0}")]
pub struct Unmade(#[source] tokio_rustls::rustls::Error);

impl Sender {
    /// A sender that reaches these `models`, trusts the roots Mozilla trusts,
    /// and waits for each answer as long as
    /// [whom it asks](oleaph_storage::Addressee::patience) may take.
    ///
    /// # Errors
    ///
    /// When TLS refuses the configuration.
    pub fn new(models: Models) -> Result<Self, Unmade> {
        let config = oleaph_fetch::Authorities::default().tls().map_err(Unmade)?;
        Ok(Self {
            tls: TlsConnector::from(Arc::new(config)),
            models: Arc::new(models),
            patience: None,
        })
    }

    /// The same sender, which waits up to `patience` for each answer.
    #[must_use]
    pub fn within(&self, patience: Duration) -> Self {
        Self {
            patience: Some(patience),
            ..self.clone()
        }
    }

    /// Sends `outcall`, which no other has the `name` of, if `allowed` names
    /// where it goes: what came back.
    ///
    /// # Errors
    ///
    /// Why nothing came back: [`Unanswered::Forbidden`] when `allowed`
    /// does not name the place or does not let it lie inside a private network,
    /// [`Unanswered::TimedOut`], [`Unanswered::TooLarge`] when the body
    /// is longer than the outcall's limit, and [`Unanswered::Failed`]
    /// otherwise.
    pub async fn send(&self, name: &str, outcall: &Asked, allowed: &Allowed) -> Fetched {
        let patience = self.patience;
        let patience = patience.unwrap_or_else(|| outcall.addressee().patience());
        tokio::time::timeout(patience, self.fetch(name, outcall, allowed))
            .await
            .unwrap_or(Err(Unanswered::TimedOut))
    }

    async fn fetch(&self, key: &str, outcall: &Asked, allowed: &Allowed) -> Fetched {
        let Some(path) = outcall.of_model() else {
            let place = Place::of(outcall)?;
            let addrs = allowed.vetted(place.host()?, place.port).await?;
            return self.ask(key, outcall, (&place, &addrs)).await;
        };
        if !allowed.admits_models() {
            return Err(Unanswered::Forbidden);
        }
        match self.models.route(outcall, path) {
            Routed::To(server) => {
                let place = Place::of(&server)?;
                let addrs = found(place.host()?, place.port).await?;
                self.ask(key, &server, (&place, &addrs)).await
            }
            Routed::Here(response) => Ok(response),
        }
    }

    /// Sends `outcall` to its `place`, at the first of its addresses that takes
    /// the connection.
    async fn ask(
        &self,
        key: &str,
        outcall: &Asked,
        (place, addrs): (&Place, &[SocketAddr]),
    ) -> Fetched {
        let Place { uri, secure, .. } = place;
        let host = place.host()?;
        let request = request(key, outcall, uri)?;
        let stream = TcpStream::connect(addrs)
            .await
            .map_err(|_| Unanswered::Failed)?;
        match secure {
            Secure::Plain => exchange(stream, request, outcall.limit()).await,
            Secure::Tls => {
                let name = ServerName::try_from(
                    host.trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_owned(),
                )
                .map_err(|_| Unanswered::Failed)?;
                let stream = self
                    .tls
                    .connect(name, stream)
                    .await
                    .map_err(|_| Unanswered::Failed)?;
                exchange(stream, request, outcall.limit()).await
            }
        }
    }
}

/// Where a request goes.
struct Place {
    uri: Uri,
    secure: Secure,
    port: u16,
}

impl Place {
    fn of(outcall: &Asked) -> Result<Self, Unanswered> {
        let uri: Uri = outcall.url().parse().map_err(|_| Unanswered::Failed)?;
        let secure = Secure::of(&uri).ok_or(Unanswered::Failed)?;
        let port = uri.port_u16().unwrap_or_else(|| secure.port());
        Ok(Self { uri, secure, port })
    }

    fn host(&self) -> Result<&str, Unanswered> {
        self.uri.host().ok_or(Unanswered::Failed)
    }
}

/// Whether a request goes over TLS.
#[derive(Debug, Clone, Copy)]
enum Secure {
    Plain,
    Tls,
}

impl Secure {
    /// How `uri` goes: over TLS for `https`, plain for `http`, and not at
    /// all for any other scheme.
    fn of(uri: &Uri) -> Option<Self> {
        match uri.scheme_str() {
            Some("https") => Some(Self::Tls),
            Some("http") => Some(Self::Plain),
            _ => None,
        }
    }

    /// The port a URL that names none means.
    const fn port(self) -> u16 {
        match self {
            Self::Plain => 80,
            Self::Tls => 443,
        }
    }
}

/// Whether `ip` is an address the world reaches: not this machine, a
/// private or shared network, a link, or a reserved block.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [first, second, third, _] = v4.octets();
            let shared = first == 100 && (64..128).contains(&second);
            // Some clouds tell a machine about itself at one of these.
            let assigned = [first, second, third] == [192, 0, 0];
            let of_benchmarks = first == 198 && matches!(second, 18 | 19);
            let reserved = first == 0 || first >= 240;
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || shared
                || assigned
                || of_benchmarks
                || reserved)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or_else(
            || {
                let [first, ..] = v6.segments();
                let unique_local = first & 0xFE00 == 0xFC00;
                let link_local = first & 0xFFC0 == 0xFE80;
                // A gateway makes an IPv4 address of what these end in.
                if let [0x64, 0xFF9B, .., high, low] = v6.segments() {
                    let [[a, b], [c, d]] = [high, low].map(u16::to_be_bytes);
                    return is_public(IpAddr::from([a, b, c, d]));
                }
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || unique_local
                    || link_local)
            },
            |v4| is_public(IpAddr::V4(v4)),
        ),
    }
}

/// The request `outcall` asks for, to `uri`.
fn request(key: &str, outcall: &Asked, uri: &Uri) -> Result<Request<Full<Bytes>>, Unanswered> {
    let failed = |_| Unanswered::Failed;
    let target = uri.path_and_query().map_or("/", |target| target.as_str());
    let authority = uri.authority().ok_or(Unanswered::Failed)?.as_str();
    let mut request = Request::builder()
        .method(verb(outcall.method()).ok_or(Unanswered::Failed)?)
        .uri(target)
        .header(HOST, authority);
    // A client of a service may name the request itself, the same each time the
    // app runs.
    let mut names = outcall.headers().iter().map(|(name, _)| name);
    if !names.any(|name| name.eq_ignore_ascii_case(IDEMPOTENCY_KEY)) {
        request = request.header(IDEMPOTENCY_KEY, key);
    }
    for (name, value) in outcall.headers() {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Unanswered::Failed)?;
        let value = HeaderValue::from_bytes(value).map_err(|_| Unanswered::Failed)?;
        request = request.header(name, value);
    }
    request
        .body(Full::new(Bytes::copy_from_slice(outcall.body())))
        .map_err(failed)
}

/// The method `method` names, if this sender knows it.
fn verb(method: Method) -> Option<Verb> {
    Some(match method {
        Method::Get => Verb::GET,
        Method::Head => Verb::HEAD,
        Method::Post => Verb::POST,
        Method::Put => Verb::PUT,
        Method::Patch => Verb::PATCH,
        Method::Delete => Verb::DELETE,
        Method::Query => Verb::from_bytes(b"QUERY").ok()?,
        _ => return None,
    })
}

/// Sends `request` over `stream`: the answer, its body no longer than
/// `limit` bytes.
async fn exchange<S>(stream: S, request: Request<Full<Bytes>>, limit: u32) -> Fetched
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sending, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Unanswered::Failed)?;
    let driving = tokio::spawn(connection);
    let answered = sending.send_request(request).await;
    let response = answered.map_err(|_| Unanswered::Failed)?;
    let status = response.status().as_u16();
    let headers: Vec<Header> = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()))
        .collect();
    let most = usize::try_from(limit).unwrap_or(usize::MAX);
    let body = Limited::new(response.into_body(), most)
        .collect()
        .await
        .map_err(|error| {
            if error.is::<http_body_util::LengthLimitError>() {
                Unanswered::TooLarge
            } else {
                Unanswered::Failed
            }
        })?
        .to_bytes()
        .to_vec();
    driving.abort();
    Ok(Response::new(status, headers, body))
}

#[cfg(test)]
mod tests;
