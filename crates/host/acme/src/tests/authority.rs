//! An authority that looks who runs a name before it makes a certificate, as
//! RFC 8555, 8737 and 9773 say, but signs for whoever asks.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, IsCa, Issuer, KeyPair,
};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, CertificateSigningRequestDer};
use rustls::{RootCertStore, ServerConfig};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::client;

/// When the certificates it makes begin and end, and when it says to renew
/// them, in years.
#[derive(Debug, Clone, Copy)]
pub(super) struct Years {
    made: (i32, i32),
    renewed: (i32, i32),
}

impl Years {
    pub(super) const fn new(made: (i32, i32), renewed: (i32, i32)) -> Self {
        Self { made, renewed }
    }
}

/// What it knows of an order.
struct Ordered {
    name: String,
    replaces: Option<String>,
    looked: Option<Result<(), &'static str>>,
    certificate: Option<String>,
}

/// An authority of a test, that stops when dropped.
pub(super) struct Fake {
    known: Arc<Known>,
    serving: tokio::task::JoinHandle<()>,
}

struct Known {
    addr: SocketAddr,
    /// Where the names lead.
    server: Mutex<SocketAddr>,
    root: (CertificateDer<'static>, String),
    issuer: Issuer<'static, KeyPair>,
    years: Mutex<Years>,
    /// Of the account's key.
    thumbprint: Mutex<String>,
    accounts: AtomicUsize,
    orders: Mutex<Vec<Ordered>>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Fake {
    /// One that finds every name at `server`.
    pub(super) async fn open(server: SocketAddr, years: Years) -> Self {
        let mut root = CertificateParams::new(Vec::new()).unwrap();
        root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let signed = root.self_signed(&key).unwrap();
        let issuer = Issuer::new(root, key);
        let own = KeyPair::generate().unwrap();
        let shown = CertificateParams::new(["localhost".to_owned()]).unwrap();
        let shown = shown.signed_by(&own, &issuer).unwrap();
        let config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![shown.der().clone()], own.into())
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let known = Arc::new(Known {
            addr: listener.local_addr().unwrap(),
            server: Mutex::new(server),
            root: (signed.der().clone(), signed.pem()),
            issuer,
            years: Mutex::new(years),
            thumbprint: Mutex::default(),
            accounts: AtomicUsize::default(),
            orders: Mutex::default(),
        });
        let serving = tokio::spawn(Arc::clone(&known).serve(listener, Arc::new(config)));
        Self { known, serving }
    }

    pub(super) fn directory(&self) -> String {
        self.known.url("directory")
    }

    /// What vouches for it, and for whoever it makes a certificate for, in
    /// PEM.
    pub(super) fn root(&self) -> &str {
        &self.known.root.1
    }

    /// Those whom a client trusts that trusts it.
    pub(super) fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add(self.known.root.0.clone()).unwrap();
        roots
    }

    /// Has the names lead to `server`.
    pub(super) fn lead_to(&self, server: SocketAddr) {
        *self.known.server.lock() = server;
    }

    pub(super) fn say(&self, years: Years) {
        *self.known.years.lock() = years;
    }

    pub(super) fn accounts(&self) -> usize {
        self.known.accounts.load(Ordering::Relaxed)
    }

    /// The names that certificates were ordered for, and whether each was to
    /// replace another.
    pub(super) fn ordered(&self) -> Vec<(String, bool)> {
        let orders = self.known.orders.lock();
        let told = |order: &Ordered| (order.name.clone(), order.replaces.is_some());
        orders.iter().map(told).collect()
    }
}

impl Known {
    fn url(&self, path: &str) -> String {
        format!("https://localhost:{}/{path}", self.addr.port())
    }

    async fn serve(self: Arc<Self>, listener: TcpListener, config: Arc<ServerConfig>) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let tls = TlsAcceptor::from(Arc::clone(&config));
            drop(tokio::spawn(Arc::clone(&self).attend(tls, stream)));
        }
    }

    /// Answers the client of `stream` for as long as it asks.
    async fn attend(self: Arc<Self>, tls: TlsAcceptor, stream: TcpStream) {
        let stream = TokioIo::new(tls.accept(stream).await.unwrap());
        let service = service_fn(move |request| Arc::clone(&self).read(request));
        let served = http1::Builder::new().serve_connection(stream, service);
        drop(served.await);
    }

    async fn read(
        self: Arc<Self>,
        request: Request<Incoming>,
    ) -> Result<Response<Full<Bytes>>, Infallible> {
        let path = request.uri().path().trim_start_matches('/').to_owned();
        let body = request.into_body().collect().await.unwrap().to_bytes();
        Ok(self.answer(&path, &body))
    }

    /// What is said, unsigned, in the `body` of a request.
    fn said(part: &str, body: &[u8]) -> Value {
        let signed: Value = serde_json::from_slice(body).unwrap_or_default();
        let part = signed[part].as_str().unwrap_or_default();
        let part = URL_SAFE_NO_PAD.decode(part).unwrap();
        serde_json::from_slice(&part).unwrap_or_default()
    }

    fn answer(self: Arc<Self>, path: &str, body: &[u8]) -> Response<Full<Bytes>> {
        let (kind, id) = path.split_once('/').unwrap_or((path, ""));
        let nth = id.parse::<usize>().unwrap_or_default();
        let mut head = Response::builder()
            .header("replay-nonce", "bm9uY2U")
            .header("retry-after", "0");
        let said = match kind {
            "directory" => json!({
                "newNonce": self.url("nonce"),
                "newAccount": self.url("account"),
                "newOrder": self.url("new"),
                "revokeCert": self.url("revoke"),
                "renewalInfo": self.url("renewal"),
            }),
            "account" => {
                let _before = self.accounts.fetch_add(1, Ordering::Relaxed);
                let jwk = Self::said("protected", body)["jwk"].clone();
                // The members of the key that count, in their order (RFC 7638).
                let members = ["crv", "kty", "x", "y"].map(|name| (name, jwk[name].clone()));
                let key = serde_json::to_vec(&BTreeMap::from(members)).unwrap();
                *self.thumbprint.lock() = URL_SAFE_NO_PAD.encode(Sha256::digest(key));
                head = head.status(201).header("location", self.url("account/1"));
                json!({ "status": "valid" })
            }
            "new" => {
                let asked = Self::said("payload", body);
                let ordered = Ordered {
                    name: asked["identifiers"][0]["value"].as_str().unwrap().into(),
                    replaces: asked["replaces"].as_str().map(Into::into),
                    looked: None,
                    certificate: None,
                };
                let mut orders = self.orders.lock();
                let next = orders.len();
                head = head
                    .status(201)
                    .header("location", self.url(&format!("order/{next}")));
                let said = self.order(next, &ordered);
                orders.push(ordered);
                said
            }
            "challenge" => {
                // It looks in its own time.
                let known = Arc::clone(&self);
                drop(tokio::spawn(async move {
                    let looked = known.look(nth).await;
                    known.orders.lock()[nth].looked = Some(looked);
                }));
                self.challenge(nth, None)
            }
            "authorization" => {
                let order = &self.orders.lock()[nth];
                let (name, looked) = (order.name.clone(), order.looked);
                json!({
                    "identifier": { "type": "dns", "value": name },
                    "status": status(looked),
                    "challenges": [self.challenge(nth, looked)],
                })
            }
            "finalize" => {
                let asked = Self::said("payload", body);
                let mut orders = self.orders.lock();
                orders[nth].certificate = Some(self.sign(asked["csr"].as_str().unwrap()));
                self.order(nth, &orders[nth])
            }
            "order" => self.order(nth, &self.orders.lock()[nth]),
            "certificate" => {
                let chain = self.orders.lock()[nth].certificate.clone().unwrap();
                return head.body(chain.into()).unwrap();
            }
            "renewal" => {
                let (start, end) = self.years.lock().renewed;
                let at = |year: i32| format!("{year}-01-01T00:00:00Z");
                json!({ "suggestedWindow": { "start": at(start), "end": at(end) } })
            }
            _ => Value::Null,
        };
        head.body(said.to_string().into()).unwrap()
    }

    fn order(&self, nth: usize, order: &Ordered) -> Value {
        let status = match (order.looked, &order.certificate) {
            (_, Some(_)) => "valid",
            (Some(Ok(())), None) => "ready",
            (looked, None) => status(looked),
        };
        json!({
            "status": status,
            "replaces": order.replaces,
            "authorizations": [self.url(&format!("authorization/{nth}"))],
            "finalize": self.url(&format!("finalize/{nth}")),
            "certificate": order.certificate.as_ref().map(|_| self.url(&format!("certificate/{nth}"))),
        })
    }

    fn challenge(&self, nth: usize, looked: Option<Result<(), &'static str>>) -> Value {
        let why = looked.and_then(Result::err);
        json!({
            "type": "tls-alpn-01",
            "url": self.url(&format!("challenge/{nth}")),
            "token": format!("token{nth}"),
            "status": status(looked),
            "error": why.map(|why| json!({ "type": "urn:ietf:params:acme:error:tls", "detail": why })),
        })
    }

    /// Looks whether the server the names lead to shows what the account of
    /// the order `nth` alone knows.
    async fn look(&self, nth: usize) -> Result<(), &'static str> {
        let (server, name) = (*self.server.lock(), self.orders.lock()[nth].name.clone());
        let shown = client::shown((server, &name), &[b"acme-tls/1"], None).await;
        let shown = shown.ok_or("no certificate")?;
        let (_, shown) = x509_parser::parse_x509_certificate(&shown).unwrap();
        let expected = Sha256::digest(format!("token{nth}.{}", self.thumbprint.lock()));
        let is_known = shown.extensions().iter().any(|extension| {
            extension.critical
                && extension.oid.to_id_string() == "1.3.6.1.5.5.7.1.31"
                && extension.value.ends_with(&expected)
        });
        is_known.then_some(()).ok_or("another certificate")
    }

    fn sign(&self, csr: &str) -> String {
        let csr = CertificateSigningRequestDer::from(URL_SAFE_NO_PAD.decode(csr).unwrap());
        let mut asked = CertificateSigningRequestParams::from_der(&csr).unwrap();
        let (from, until) = self.years.lock().made;
        asked.params.not_before = rcgen::date_time_ymd(from, 1, 1);
        asked.params.not_after = rcgen::date_time_ymd(until, 1, 1);
        asked.params.use_authority_key_identifier_extension = true;
        let leaf = asked.signed_by(&self.issuer).unwrap();
        format!("{}{}", leaf.pem(), self.root.1)
    }
}

const fn status(looked: Option<Result<(), &'static str>>) -> &'static str {
    match looked {
        None => "pending",
        Some(Ok(())) => "valid",
        Some(Err(_)) => "invalid",
    }
}
