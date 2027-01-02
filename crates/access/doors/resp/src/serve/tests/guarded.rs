//! Who is let in over what, and for how long those wait who are not.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use oleaph_passes::{Password, Passwords};
use oleaph_tls::Tls;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use super::super::{Guard, INTRODUCING, INTRODUCTION, serve};
use super::{open, read_to};
use crate::connection::{Databases, Guests, Known};
use crate::keyspace::memory::Memory;

const UNKNOWN: &str = "-NOAUTH Authentication required.\r\n";

/// Those who know the password `sesame`.
fn known() -> Guests {
    let digest = Password::from(b"sesame".to_vec()).digest();
    let known = Known::of([(0, "default".to_owned())]);
    let passwords: Passwords = format!("shop default write {digest}").parse().unwrap();
    known.renew(passwords);
    Guests::Known(known)
}

/// A server of `guard`, at `host`.
async fn serving(guard: Guard, host: &str) -> SocketAddr {
    let listener = TcpListener::bind((host, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let databases = Arc::new(Databases::new(Memory::default()));
    drop(tokio::spawn(serve(
        listener,
        databases,
        (Arc::default(), guard),
    )));
    addr
}

/// A certificate, and a client that trusts it alone.
fn certified() -> (Tls, TlsConnector) {
    let names = ["localhost".to_owned()];
    let CertifiedKey { cert, signing_key } = generate_simple_self_signed(names).unwrap();
    let (chain, key) = (cert.pem(), signing_key.serialize_pem());
    let tls = Tls::new((chain.as_bytes(), key.as_bytes()), &[]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    let config = ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (tls, TlsConnector::from(Arc::new(config)))
}

async fn encrypted(addr: SocketAddr, connector: &TlsConnector) -> TlsStream<TcpStream> {
    let stream = TcpStream::connect(addr).await.unwrap();
    let name = "localhost".try_into().unwrap();
    connector.connect(name, stream).await.unwrap()
}

/// What is told over `addr` in the clear to who sends `said`, until the server
/// is done.
async fn plain(addr: SocketAddr, said: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(said).await.unwrap();
    let mut told = String::new();
    let _length = stream.read_to_string(&mut told).await.unwrap();
    told
}

/// An address of this machine that is not its loopback, as another machine
/// would reach it by. `None` where it has no network.
fn outward() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback()).then(|| ip.to_string())
}

//= docs/redis.md#encrypt-the-connections
//# The same port takes both
#[tokio::test]
async fn one_port_speaks_tls_and_not_with_who_is_on_the_machine() {
    let (tls, connector) = certified();
    let addr = serving(Guard::new(known(), Some(tls)), "127.0.0.1").await;
    let mut stream = encrypted(addr, &connector).await;
    // A reply longer than one record, which is not left half sent.
    let long = "v".repeat(100_000);
    let said = format!(
        "AUTH sesame\r\nAPPEND k x\r\n*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$100000\r\n{long}\r\nGET k\r\nQUIT\r\n"
    );
    let write = async {
        stream.write_all(said.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut told = String::new();
        let _length = stream.read_to_string(&mut told).await.unwrap();
        told
    };
    let answered = tokio::time::timeout(Duration::from_secs(20), write).await;
    assert_eq!(
        answered.unwrap(),
        format!("+OK\r\n:1\r\n+OK\r\n$100000\r\n{long}\r\n+OK\r\n")
    );
    let told = plain(addr, b"GET k\r\nAUTH sesame\r\nSTRLEN k\r\nQUIT\r\n").await;
    assert_eq!(told, format!("{UNKNOWN}+OK\r\n:100000\r\n+OK\r\n"));
}

//= docs/redis.md#encrypt-the-connections
//# from another machine, one that is not encrypted is refused
#[tokio::test]
async fn who_can_be_overheard_is_told_so_before_it_shows_anything() {
    let Some(host) = outward() else { return };
    let (tls, connector) = certified();
    let anyone = Guard::new(Guests::Anyone, Some(tls));
    for guard in [Guard::new(known(), None), anyone] {
        let addr = serving(guard, &host).await;
        let told = plain(addr, b"AUTH sesame\r\nGET k\r\n").await;
        let why = "-ERR this server is reached over TLS alone: connect with rediss://\r\n";
        assert_eq!(told, why);
    }
    let (other, _) = certified();
    let stranger = serving(Guard::new(Guests::Anyone, Some(other)), &host).await;
    let stream = TcpStream::connect(stranger).await.unwrap();
    let name = "localhost".try_into().unwrap();
    let refused = connector.connect(name, stream).await;
    assert!(refused.is_err(), "it has another certificate");
    // Nobody has anything to hide where anyone may come.
    let addr = serving(open(), &host).await;
    assert_eq!(plain(addr, b"PING\r\nQUIT\r\n").await, "+PONG\r\n+OK\r\n");
}

//= docs/redis.md#say-who-may-connect
//# It has a minute to show one
#[tokio::test(start_paused = true)]
async fn who_shows_nothing_is_let_go_after_a_while() {
    let addr = serving(Guard::new(known(), None), "127.0.0.1").await;
    let began = tokio::time::Instant::now();
    let [mut silent, mut asks, mut shown] = [
        TcpStream::connect(addr).await.unwrap(),
        TcpStream::connect(addr).await.unwrap(),
        TcpStream::connect(addr).await.unwrap(),
    ];
    shown.write_all(b"AUTH sesame\r\n").await.unwrap();
    assert_eq!(read_to(&mut shown, "+OK\r\n").await, "+OK\r\n");
    tokio::time::sleep(INTRODUCING / 2).await;
    asks.write_all(b"PING\r\n").await.unwrap();
    assert_eq!(read_to(&mut asks, UNKNOWN).await, UNKNOWN);
    for stream in [&mut silent, &mut asks] {
        let mut rest = Vec::new();
        let _length = stream.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty(), "{rest:?}");
    }
    let lasted = began.elapsed();
    assert!(lasted >= INTRODUCING, "{lasted:?}");
    assert!(
        lasted < INTRODUCING * 11 / 10,
        "asking buys no time: {lasted:?}"
    );
    tokio::time::sleep(INTRODUCING).await;
    shown.write_all(b"RESET\r\n").await.unwrap();
    assert_eq!(read_to(&mut shown, "+RESET\r\n").await, "+RESET\r\n");
    // It has as long again to show who it is now.
    tokio::time::sleep(INTRODUCING / 2).await;
    shown.write_all(b"AUTH sesame\r\n").await.unwrap();
    assert_eq!(read_to(&mut shown, "+OK\r\n").await, "+OK\r\n");
}

//= docs/redis.md#say-who-may-connect
//# and may send no more than 32 KiB at once until then
#[tokio::test]
async fn who_shows_nothing_may_send_little() {
    let addr = serving(Guard::new(known(), None), "127.0.0.1").await;
    let fits = "a".repeat(INTRODUCTION - 100);
    let said = format!("AUTH {fits}\r\nAUTH sesame\r\nQUIT\r\n");
    let told = plain(addr, said.as_bytes()).await;
    assert!(told.ends_with("disabled.\r\n+OK\r\n+OK\r\n"), "{told}");
    let mut long = format!("*2\r\n$4\r\nAUTH\r\n${}\r\n", 1 << 20).into_bytes();
    long.resize(INTRODUCTION + 100, b'a');
    assert_eq!(plain(addr, &long).await, UNKNOWN);
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(b"AUTH sesame\r\n").await.unwrap();
    assert_eq!(read_to(&mut stream, "+OK\r\n").await, "+OK\r\n");
    long.resize(2 * INTRODUCTION, b'a');
    stream.write_all(&long).await.unwrap();
    let quiet = tokio::time::timeout(Duration::from_millis(100), stream.read_u8());
    assert!(quiet.await.is_err(), "it may send as much as anyone");
}
