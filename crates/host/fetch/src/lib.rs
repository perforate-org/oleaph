//! Asks servers elsewhere over HTTP and HTTPS, from threads that may block,
//! such as those that keep copies of files at other places.

use std::io;
use std::sync::mpsc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::{self, PemObject as _};
use rustls::{ClientConfig, RootCertStore};
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

/// How long a server may take to answer a request with no body, and between
/// one piece of its answer and the next.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long each whole MiB of a request's body may take to send, besides.
const SENDING: Duration = Duration::from_secs(1);

/// How long a request with a body of `len` bytes may go unanswered.
fn patience(len: usize) -> Duration {
    let mebibytes = u32::try_from(len >> 20).unwrap_or(u32::MAX);
    PATIENCE.saturating_add(SENDING.saturating_mul(mebibytes))
}

/// How long to wait before each time a request is sent again, when it
/// failed for a reason that may pass.
const PAUSES: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(400),
    Duration::from_millis(1_600),
    Duration::from_millis(6_400),
];

/// Whose word counts for the certificates of servers elsewhere: the roots that
/// Mozilla trusts, and those that are added.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Authorities(Vec<CertificateDer<'static>>);

/// A file does not name authorities.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BadAuthorities {
    /// It is not PEM.
    #[error("not certificates in PEM: {0}")]
    Pem(#[from] pem::Error),
    /// It holds no certificate.
    #[error("no certificate in PEM")]
    None,
    /// One of its certificates cannot vouch for others.
    #[error("not the certificate of an authority: {0}")]
    Certificate(#[from] rustls::Error),
}

impl Authorities {
    /// These, and those whose certificates `pem` holds.
    ///
    /// # Errors
    ///
    /// When it holds none, or something else.
    pub fn and(mut self, pem: &[u8]) -> Result<Self, BadAuthorities> {
        let mut added = RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(pem) {
            let certificate = certificate?;
            added.add(certificate.clone())?;
            self.0.push(certificate);
        }
        if added.is_empty() {
            return Err(BadAuthorities::None);
        }
        Ok(self)
    }

    /// How the servers they vouch for are spoken with over TLS: with a key
    /// exchange that stands against a quantum computer where they take one.
    ///
    /// # Errors
    ///
    /// When TLS refuses the configuration.
    pub fn tls(self) -> Result<ClientConfig, rustls::Error> {
        let mut roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        for added in self.0 {
            roots.add(added)?;
        }
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        Ok(ClientConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth())
    }
}

/// What a server answered, all of it.
pub type Answer = Response<Vec<u8>>;

/// Asks servers, over connections that it keeps for the next request.
///
/// Each request waits for its answer, from a thread that may block: it runs
/// on a thread of the fetcher's own.
#[derive(Debug)]
pub struct Fetcher {
    /// The most bytes of an answer's body that it reads.
    most: usize,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    /// There until it is dropped.
    runtime: Option<Runtime>,
}

impl Fetcher {
    /// One whose own thread is named `thread`.
    ///
    /// # Errors
    ///
    /// When its thread cannot start, or TLS refuses its configuration.
    pub fn new(thread: &str) -> io::Result<Self> {
        Self::trusting(thread, Authorities::default())
    }

    /// One whose own thread is named `thread`, which asks the servers that
    /// `authorities` vouch for.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn trusting(thread: &str, authorities: Authorities) -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name(thread)
            .enable_all()
            .build()?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(authorities.tls().map_err(io::Error::other)?)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            most: usize::MAX,
            client: Client::builder(TokioExecutor::new()).build(connector),
            runtime: Some(runtime),
        })
    }

    /// The same, that reads at most `most` bytes of an answer's body: a longer
    /// answer is an error.
    #[must_use]
    pub const fn reading(mut self, most: usize) -> Self {
        self.most = most;
        self
    }

    /// What the server answers the request that `made` makes. It is made and
    /// sent again a few times while it fails for a reason that may pass, such
    /// as a lost connection or an overloaded server, so it must do no harm to
    /// ask it twice.
    ///
    /// # Errors
    ///
    /// Those of `made`, and when the server cannot be reached or does not
    /// answer in time. Its refusals are answers.
    pub fn ask(&self, made: impl Fn() -> io::Result<Request<Bytes>>) -> io::Result<Answer> {
        let mut pauses = PAUSES.iter();
        loop {
            let answered = self.send(made()?);
            let may_pass = answered.as_ref().map_or(true, |answer| {
                let status = answer.status();
                status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
            });
            match pauses.next() {
                Some(pause) if may_pass => std::thread::sleep(*pause),
                Some(_) | None => return answered,
            }
        }
    }

    /// Sends `request` once: what the server answers.
    fn send(&self, request: Request<Bytes>) -> io::Result<Answer> {
        let sending = patience(request.body().len());
        let answering = self.client.request(request.map(Full::new));
        let most = self.most;
        let answering = async move {
            let response = timeout(sending, answering).await?;
            let (head, rest) = response.map_err(io::Error::other)?.into_parts();
            let mut rest = Limited::new(rest, most);
            let mut body = Vec::new();
            while let Some(frame) = timeout(PATIENCE, rest.frame()).await? {
                let frame = frame.map_err(io::Error::other)?;
                body.extend_from_slice(frame.data_ref().map_or(&[], |piece| piece));
            }
            Ok(Response::from_parts(head, body))
        };
        let (answered, answer) = mpsc::sync_channel(1);
        let runtime = self.runtime.as_ref();
        let _asking = runtime.map(|runtime| {
            runtime.spawn(async move {
                // Whoever asked waits until it is here.
                let _heard = answered.send(answering.await);
            })
        });
        answer
            .recv()
            .map_err(io::Error::other)?
            .map_err(|error: io::Error| io::Error::new(error.kind(), causes(&error)))
    }
}

impl Drop for Fetcher {
    /// Leaves its thread to end by itself, as a thread that must not block
    /// may drop it.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// `error` and what caused it, in words.
fn causes(error: &dyn std::error::Error) -> String {
    std::iter::successors(error.source(), |cause| cause.source())
        .fold(error.to_string(), |said, cause| format!("{said}: {cause}"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{self, BufRead as _, BufReader, Write as _};
    use std::net::{SocketAddr, TcpListener};
    use std::thread;
    use std::time::Duration;

    use hyper::body::Bytes;
    use hyper::{Request, StatusCode};
    use tokio::runtime::Builder;

    use super::{Authorities, BadAuthorities, Fetcher, causes, patience};
    use rustls::NamedGroup;

    /// A server that answers one request after the other with `answers`, each
    /// on a connection of its own.
    fn server(answers: &'static [&'static str]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let _serving = thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let head = lines.map_while(|line| line.ok().filter(|line| !line.is_empty()));
                head.for_each(drop);
                let (status, body) = answer.split_once(' ').unwrap_or((answer, ""));
                let len = body.len();
                write!(
                    stream,
                    "HTTP/1.1 {status} It\r\nlocation: /there\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        address
    }

    fn asked(address: SocketAddr, times: &Cell<u8>) -> io::Result<super::Answer> {
        Fetcher::new("test")?.ask(|| {
            times.set(times.get().saturating_add(1));
            Request::get(format!("http://{address}/"))
                .body(Bytes::new())
                .map_err(io::Error::other)
        })
    }

    #[test]
    fn a_post_quantum_key_exchange_is_offered_first() {
        let config = Authorities::default().tls().unwrap();
        let offered: Vec<_> = config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            offered.first(),
            Some(&NamedGroup::X25519MLKEM768),
            "{offered:?}"
        );
    }

    #[test]
    fn what_may_pass_is_asked_again() {
        let times = Cell::new(0);
        let address = server(&["503", "429", "200 hello"]);
        let answer = asked(address, &times).unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.headers()["location"], "/there");
        assert_eq!(answer.body(), b"hello");
        assert_eq!(times.get(), 3);
    }

    #[test]
    fn an_answer_too_long_is_not_read() {
        for (most, reads) in [(5, true), (4, false)] {
            // Whatever may pass is asked again.
            let address = server(&["200 hello"; 5]);
            let answer = Fetcher::new("test").unwrap().reading(most).ask(|| {
                Request::get(format!("http://{address}/"))
                    .body(Bytes::new())
                    .map_err(io::Error::other)
            });
            assert_eq!(answer.is_ok(), reads, "{answer:?}");
        }
    }

    #[test]
    fn a_refusal_is_an_answer() {
        let times = Cell::new(0);
        let answer = asked(server(&["404 none"]), &times).unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert_eq!(answer.body(), b"none");
        assert_eq!(times.get(), 1);
    }

    #[test]
    fn a_request_that_cannot_be_made_is_not_sent() {
        let times = Cell::new(0_u8);
        let made = || {
            times.set(times.get().saturating_add(1));
            Err(io::Error::other("no"))
        };
        let error = Fetcher::new("test").unwrap().ask(made).unwrap_err();
        assert_eq!((error.to_string().as_str(), times.get()), ("no", 1));
    }

    /// A runtime that is dropped where nothing may block panics, unless it is
    /// left to end by itself.
    #[test]
    fn it_may_be_dropped_where_nothing_may_block() {
        let fetcher = Fetcher::new("test").unwrap();
        let elsewhere = Builder::new_current_thread().build().unwrap();
        elsewhere.block_on(async move { drop(fetcher) });
    }

    #[test]
    fn a_large_body_has_the_time_it_takes() {
        assert_eq!(patience((1 << 20) - 1), Duration::from_secs(60));
        assert_eq!(patience(256 << 20), Duration::from_secs(60 + 256));
    }

    #[test]
    fn an_error_says_what_caused_it() {
        #[derive(Debug)]
        struct Outer(io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("outer")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let deep = Outer(io::Error::other("inner"));
        assert_eq!(causes(&deep), "outer: inner");
    }

    #[test]
    fn what_is_no_authority_is_told() {
        let and = |pem: &str| Authorities::default().and(pem.as_bytes()).unwrap_err();
        assert!(matches!(and(""), BadAuthorities::None));
        let of =
            |inside| format!("-----BEGIN CERTIFICATE-----\n{inside}\n-----END CERTIFICATE-----\n");
        assert!(matches!(and(&of("AAAA")), BadAuthorities::Certificate(_)));
        assert!(matches!(and(&of("!")), BadAuthorities::Pem(_)));
    }
}
