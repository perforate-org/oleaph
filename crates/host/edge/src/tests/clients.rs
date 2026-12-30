//! Clients of a server that ends TLS itself.

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes};
use hyper::client::conn::{http1, http2};
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use oleaph_doors::Network;
use oleaph_doors::senders::{Act, Senders};
use oleaph_tls::Tls;
use rcgen::{CertifiedKey, KeyPair, generate_simple_self_signed};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, ClientConnection, RootCertStore};

use super::super::{Answered, Arriving, Asker, Entrance, Moved, Unread};

/// Longer than a request takes.
const LONG: Duration = Duration::from_secs(10);

/// A server with a certificate of its own, which stops when dropped.
struct Edge {
    addr: std::net::SocketAddr,
    certificate: CertifiedKey<KeyPair>,
    serving: tokio::task::JoinHandle<std::convert::Infallible>,
}

impl Drop for Edge {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Edge {
    async fn open() -> Self {
        let certificate = generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let (chain, key) = (
            certificate.cert.pem(),
            certificate.signing_key.serialize_pem(),
        );
        let tls = Tls::new((chain.as_bytes(), key.as_bytes()), Entrance::SPOKEN).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serving = tokio::spawn(Entrance::edge(listener, tls).each(told));
        Self {
            addr,
            certificate,
            serving,
        }
    }

    /// How a client that speaks `spoken` encrypts, which trusts the server.
    fn trusted_by(&self, spoken: &[u8]) -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(self.certificate.cert.der().clone()).unwrap();
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![spoken.to_vec()];
        Arc::new(config)
    }

    /// A connection of a client that speaks `spoken`.
    async fn met(&self, spoken: &[u8]) -> TlsStream<TcpStream> {
        let stream = TcpStream::connect(self.addr).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        let connector = TlsConnector::from(self.trusted_by(spoken));
        let stream = connector.connect(name, stream).await.unwrap();
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(spoken));
        stream
    }
}

/// How much of a body [`told`] reads.
const MOST: usize = 1 << 20;

/// Answers with what the request `asked` says, unless that is too much.
async fn told(asked: Request<Arriving>) -> Answered {
    if asked.body().size_hint().lower() > u64::try_from(MOST).unwrap() {
        let mut refused = Response::new(Full::default());
        *refused.status_mut() = Unread::TooLong(MOST).status();
        return Ok(refused);
    }
    let mut told = format!("{} {}", asked.method(), asked.uri());
    for name in ["host", "x-forwarded-for", "x-forwarded-proto"] {
        let value = asked.headers().get(name).map(|value| value.to_str());
        told = format!("{told} {}", value.unwrap().unwrap());
    }
    let body = asked.into_body().collect().await.unwrap().to_bytes();
    let told = format!("{told} {}", String::from_utf8_lossy(&body));
    Ok(Response::new(Full::new(told.into())))
}

/// A request to `origin`.
fn asking(origin: &str) -> Request<Full<Bytes>> {
    Request::post(format!("{origin}/games/chess/move?arg=e4"))
        .header("host", "localhost")
        .body(Full::new(Bytes::from_static(b"e5")))
        .unwrap()
}

//= docs/https.md#https
//# It speaks HTTP/2 and HTTP/1.1.
#[tokio::test]
async fn a_request_is_told_alike_in_either_version_of_http() {
    let edge = Edge::open().await;
    let expected = "POST /games/chess/move?arg=e4 localhost 127.0.0.1 https e5";

    let one = TokioIo::new(edge.met(b"http/1.1").await);
    let (mut one, driving_one) = http1::handshake(one).await.unwrap();
    drop(tokio::spawn(driving_one));
    let first = one.send_request(asking("")).await.unwrap();
    let first = first.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(first, expected);

    let two = TokioIo::new(edge.met(b"h2").await);
    let (mut two, driving_two) = http2::handshake(TokioExecutor::new(), two).await.unwrap();
    drop(tokio::spawn(driving_two));
    // Several at once, over the one connection.
    let asked = (0..8).map(|_| two.send_request(asking("https://localhost")));
    for second in futures_util::future::join_all(asked).await {
        let second = second.unwrap().into_body().collect().await.unwrap();
        assert_eq!(second.to_bytes(), expected);
    }

    // The client goes by what the server allows by now.
    let body = "e6".repeat(100_000);
    let mut long = asking("https://localhost");
    *long.body_mut() = Full::new(body.clone().into());
    let long = tokio::time::timeout(LONG, two.send_request(long)).await;
    let long = long.unwrap().unwrap().into_body().collect().await.unwrap();
    assert!(long.to_bytes().ends_with(body.as_bytes()));
}

//= docs/protection.md#who-asks-too-often
//# That is over HTTP and HTTPS, to S3, search and the console, and those of
//# [guests](shared-shards.md).
#[tokio::test]
async fn each_request_goes_on_record_and_says_whom_it_comes_from() {
    let edge = Edge::open().await;
    let requests = || Senders::here().tally(Act::Request).all();
    let before = requests();
    let one = TokioIo::new(edge.met(b"http/1.1").await);
    let (mut one, driving) = http1::handshake(one).await.unwrap();
    drop(tokio::spawn(driving));
    for _ in 0..3 {
        let answered = one.send_request(asking("")).await.unwrap();
        let _told = answered.into_body().collect().await.unwrap();
    }
    assert!(requests() >= before + 3);
}

//= docs/protection.md#behind-a-proxy
//# its share of the memory for requests, how often it asks, and the [limits of
//# an app](apps.md#limit-how-often-each-may-ask).
#[tokio::test]
async fn a_request_that_a_proxy_passes_on_is_of_whom_it_says() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut entrance = Entrance::plain(listener);
    entrance.proxies = "127.0.0.1".parse().unwrap();
    let who = |request: Request<Arriving>| {
        let asker = Asker::of(request.extensions());
        let told = format!("{asker:?} {:?}", request.into_body());
        std::future::ready(Ok(Response::new(Full::new(Bytes::from(told)))))
    };
    let _serving = tokio::spawn(entrance.each(who));
    let stream = TokioIo::new(TcpStream::connect(addr).await.unwrap());
    let (mut one, driving) = http1::handshake(stream).await.unwrap();
    drop(tokio::spawn(driving));
    let mut request = asking("");
    let _none = request
        .headers_mut()
        .insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
    let told = one.send_request(request).await.unwrap();
    let told = told.into_body().collect().await.unwrap().to_bytes();
    let told = String::from_utf8_lossy(&told);
    assert_eq!(told.matches("203.0.113.9").count(), 2, "{told}");
}

#[test]
fn one_that_fails_too_often_to_prove_who_it_is_is_remembered() {
    let network = Network::of([203, 0, 113, 1].into());
    let mut request = Request::new(());
    assert_eq!(Asker::of(request.extensions()), Asker::default());
    let _none = request.extensions_mut().insert(Asker::from(network));
    assert!(network.is_some());
    assert_eq!(Asker::of(request.extensions()).network(), network);
    for _ in 0..200 {
        Asker::of(request.extensions()).failed();
    }
    let beyond = Senders::here().beyond(Act::Failure);
    assert!(beyond.iter().any(|it| Some(it.network()) == network));
    assert!(Senders::here().beyond(Act::Request).is_empty());
}

/// What a client on `stream` is told that hears it is refused only once it
/// sent all it had to say.
async fn refused(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> String {
    let length = 16 << 20;
    let asked = format!("POST / HTTP/1.1\r\nhost: localhost\r\ncontent-length: {length}\r\n\r\n");
    let mut heard = vec![0; 1];
    let asking = async {
        stream.write_all(asked.as_bytes()).await?;
        let _first = stream.read_exact(&mut heard).await?;
        stream.write_all(&vec![b'x'; length]).await?;
        stream.read_to_end(&mut heard).await
    };
    let told = tokio::time::timeout(LONG, asking).await.unwrap();
    let _length = told.unwrap();
    String::from_utf8(heard).unwrap()
}

//= docs/protection.md#memory-for-requests
//# **A client that is refused while it is still sending** may go on for up
//# to 30 seconds, of which the node keeps nothing, so that it gets to read
//# the answer.
#[tokio::test]
async fn a_client_still_sending_hears_that_it_is_refused() {
    let edge = Edge::open().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _serving = tokio::spawn(Entrance::plain(listener).each(told));
    let plain = refused(TcpStream::connect(addr).await.unwrap()).await;
    let encrypted = refused(edge.met(b"http/1.1").await).await;
    for heard in [plain, encrypted] {
        assert!(heard.starts_with("HTTP/1.1 413 "), "{heard}");
    }
}

/// Whether the server closes `stream` within `long`.
async fn is_closed(stream: &mut (impl AsyncRead + Unpin), long: Duration) -> bool {
    let mut rest = Vec::new();
    let read = tokio::time::timeout(long, stream.read_to_end(&mut rest));
    read.await.is_ok()
}

#[tokio::test(start_paused = true)]
async fn a_client_that_says_nothing_is_let_go() {
    let edge = Edge::open().await;
    let mut silent = TcpStream::connect(edge.addr).await.unwrap();
    assert!(!is_closed(&mut silent, Duration::from_secs(9)).await);
    assert!(is_closed(&mut silent, Duration::from_secs(9)).await);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_begins_the_handshake_alone_is_let_go() {
    let edge = Edge::open().await;
    let mut begun = TcpStream::connect(edge.addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let mut hello = Vec::new();
    let mut client = ClientConnection::new(edge.trusted_by(b"h2"), name).unwrap();
    let _sent = client.write_tls(&mut hello).unwrap();
    begun.write_all(&hello).await.unwrap();
    // The server answers, and waits for what never comes.
    assert!(begun.read_u8().await.is_ok());
    assert!(!is_closed(&mut begun, Duration::from_secs(9)).await);
    assert!(is_closed(&mut begun, Duration::from_secs(9)).await);
}

//= docs/protection.md#connections
//# **Clients that stand still are let go.**
#[tokio::test(start_paused = true)]
async fn a_client_without_tls_that_never_ends_what_it_asks_is_let_go() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _serving = tokio::spawn(Entrance::plain(listener).each(told));
    let mut slow = TcpStream::connect(addr).await.unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nhost: a").await.unwrap();
    // A proxy may keep a connection it does not use for two minutes.
    assert!(!is_closed(&mut slow, Duration::from_secs(150)).await);
    assert!(is_closed(&mut slow, Duration::from_secs(60)).await);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_asks_for_nothing_more_is_let_go() {
    let edge = Edge::open().await;
    let mut one = edge.met(b"http/1.1").await;
    assert!(!is_closed(&mut one, Duration::from_secs(55)).await);
    assert!(is_closed(&mut one, Duration::from_secs(10)).await);

    let stream = TokioIo::new(edge.met(b"h2").await);
    let (mut two, driving) = http2::handshake(TokioExecutor::new(), stream)
        .await
        .unwrap();
    let mut driving = tokio::spawn(driving);
    assert_eq!(
        two.send_request(asking("https://localhost"))
            .await
            .unwrap()
            .status(),
        200
    );
    let early = tokio::time::timeout(Duration::from_secs(55), &mut driving).await;
    assert!(early.is_err(), "it may ask for more yet");
    let late = tokio::time::timeout(Duration::from_secs(130), &mut driving).await;
    assert!(late.is_ok(), "though its machine still answers");
}

//= docs/https.md#https
//# it sends everyone to the HTTPS origin (308)
#[tokio::test]
async fn whoever_comes_without_tls_is_sent_to_the_edge() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let moving = tokio::spawn(Moved::to(Some(8443)).serve(listener));
    let stream = TokioIo::new(TcpStream::connect(addr).await.unwrap());
    let (mut client, driving) = http1::handshake(stream).await.unwrap();
    drop(tokio::spawn(driving));
    let sent = client.send_request(asking("")).await.unwrap();
    assert_eq!(sent.status(), 308);
    assert_eq!(
        sent.headers()["location"],
        "https://localhost:8443/games/chess/move?arg=e4"
    );
    moving.abort();
}
