//! Sending what an app asked for: an outcall goes to its server over HTTP
//! or HTTPS, and what came back, or why nothing did, goes to the app.
//!
//! Only places the namespace names are called. A host is looked up here,
//! and a name that points inside a private network, at this machine or
//! at another reserved address is refused, so that an app cannot reach
//! what the node can but the world cannot: only a place named by its
//! address may be such an address. Each request carries its
//! [`OutcallId`] as its `Idempotency-Key`: a new leader may send it again.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{HOST, HeaderName, HeaderValue};
use hyper::{Method as Verb, Request, Uri};
use hyper_util::rt::TokioIo;
use oleaph_storage::{
    Destination, Destinations, Fetched, Header, Method, OutcallId, Request as Asked, Response,
    Unanswered,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

/// Sends outcalls: see the module docs.
#[derive(Clone)]
pub struct Sender {
    tls: TlsConnector,
    patience: Duration,
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender")
            .field("patience", &self.patience)
            .finish_non_exhaustive()
    }
}

/// Why a [`Sender`] could not be made.
#[derive(Debug, thiserror::Error)]
#[error("TLS refused its configuration: {0}")]
pub struct Unmade(#[source] tokio_rustls::rustls::Error);

impl Sender {
    /// A sender that waits up to `patience` for each answer, trusting the
    /// roots Mozilla trusts.
    ///
    /// # Errors
    ///
    /// When TLS refuses the configuration.
    pub fn new(patience: Duration) -> Result<Self, Unmade> {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(Unmade)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            tls: TlsConnector::from(Arc::new(config)),
            patience,
        })
    }

    /// Sends `outcall`, the outcall `id`, if `allowed` names where it
    /// goes: what came back.
    ///
    /// # Errors
    ///
    /// Why nothing came back: [`Unanswered::Forbidden`] when `allowed`
    /// does not name the place or it lies inside a private network,
    /// [`Unanswered::TimedOut`], [`Unanswered::TooLarge`] when the body
    /// is longer than the outcall's limit, and [`Unanswered::Failed`]
    /// otherwise.
    pub async fn send(&self, id: OutcallId, outcall: &Asked, allowed: &Destinations) -> Fetched {
        tokio::time::timeout(self.patience, self.fetch(id, outcall, allowed))
            .await
            .unwrap_or(Err(Unanswered::TimedOut))
    }

    async fn fetch(&self, id: OutcallId, outcall: &Asked, allowed: &Destinations) -> Fetched {
        let uri: Uri = outcall.url().parse().map_err(|_| Unanswered::Failed)?;
        let secure = Secure::of(&uri).ok_or(Unanswered::Failed)?;
        let host = uri.host().ok_or(Unanswered::Failed)?;
        let port = uri.port_u16().unwrap_or_else(|| secure.port());
        let destination = allowed.admitting(host, port).ok_or(Unanswered::Forbidden)?;
        let addr = vetted(host, port, destination).await?;
        let request = request(id, outcall, &uri)?;
        let stream = TcpStream::connect(addr)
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

/// The address to call `host` on `port` at, which `destination` admits:
/// the first it resolves to, unless that lies inside a private network
/// and `destination` does not name it as an address.
async fn vetted(
    host: &str,
    port: u16,
    destination: &Destination,
) -> Result<SocketAddr, Unanswered> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let mut found = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|_| Unanswered::Failed)?;
    let addr = found.next().ok_or(Unanswered::Failed)?;
    if is_public(addr.ip()) || destination.address() == Some(addr.ip()) {
        Ok(addr)
    } else {
        Err(Unanswered::Forbidden)
    }
}

/// Whether `ip` is an address the world reaches: not this machine, a
/// private or shared network, a link, or a reserved block.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            let shared = first == 100 && (64..128).contains(&second);
            let reserved = first == 0 || first >= 240;
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || shared
                || reserved)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or_else(
            || {
                let [first, ..] = v6.segments();
                let unique_local = first & 0xFE00 == 0xFC00;
                let link_local = first & 0xFFC0 == 0xFE80;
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
fn request(id: OutcallId, outcall: &Asked, uri: &Uri) -> Result<Request<Full<Bytes>>, Unanswered> {
    let failed = |_| Unanswered::Failed;
    let target = uri.path_and_query().map_or("/", |target| target.as_str());
    let authority = uri.authority().ok_or(Unanswered::Failed)?.as_str();
    let mut request = Request::builder()
        .method(verb(outcall.method()).ok_or(Unanswered::Failed)?)
        .uri(target)
        .header(HOST, authority)
        .header("idempotency-key", id.to_string());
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
