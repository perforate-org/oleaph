use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use oleaph_storage::{Destinations, Method, Request, Response, Unanswered};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{Allowed, Secure, Sender, Verb, is_public, verb};

/// A server on this machine that answers one request with `answer`, and
/// hands back what it was sent; or, given no answer, never answers.
async fn server(answer: Option<&'static str>) -> (SocketAddr, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = Vec::new();
        let mut buffer = [0; 1024];
        while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).await.unwrap();
            asked.extend_from_slice(buffer.get(..read).unwrap());
        }
        match answer {
            Some(answer) => stream.write_all(answer.as_bytes()).await.unwrap(),
            // Holds the request unanswered until the test ends.
            None => std::future::pending::<()>().await,
        }
        String::from_utf8(asked).unwrap()
    });
    (addr, serving)
}

fn allowing(places: &str) -> Allowed {
    Allowed::by_host(places.parse().unwrap())
}

fn sender() -> Sender {
    Sender::new(Duration::from_millis(500)).unwrap()
}

//= docs/apps.md#call-out-over-http
//# Each request carries an `Idempotency-Key`.
#[tokio::test]
async fn an_outcall_brings_back_the_answer_and_names_itself() {
    let (addr, serving) = server(Some("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi")).await;
    let outcall = Request::new(Method::Get, &format!("http://{addr}/price?item=7"), 1024);
    let fetched = sender()
        .send("7-5.1", &outcall, &allowing(&addr.ip().to_string()))
        .await;
    let headers = vec![("content-length".into(), b"2".to_vec())];
    assert_eq!(fetched, Ok(Response::new(200, headers, b"hi".to_vec())));
    let asked = serving.await.unwrap().to_ascii_lowercase();
    assert!(
        asked.starts_with("get /price?item=7 http/1.1\r\n"),
        "{asked}"
    );
    assert!(asked.contains("idempotency-key: 7-5.1\r\n"), "{asked}");
}

#[tokio::test]
async fn an_outcall_that_an_app_named_itself_keeps_that_name() {
    let (addr, serving) = server(Some("HTTP/1.1 204 No Content\r\n\r\n")).await;
    let named = vec![("Idempotency-Key".into(), b"order-7".to_vec())];
    let outcall = Request::new(Method::Post, &format!("http://{addr}/"), 4).with_headers(named);
    let allowed = allowing(&addr.ip().to_string());
    let fetched = sender().send("7-5.1", &outcall, &allowed).await;
    assert_eq!(fetched, Ok(Response::new(204, Vec::new(), Vec::new())));
    let asked = serving.await.unwrap().to_ascii_lowercase();
    assert!(asked.contains("idempotency-key: order-7\r\n"), "{asked}");
    assert_eq!(asked.matches("idempotency-key").count(), 1, "{asked}");
}

#[tokio::test]
async fn an_answer_longer_than_asked_for_is_too_large() {
    let (addr, _serving) = server(Some("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello")).await;
    let outcall = Request::new(Method::Get, &format!("http://{addr}/"), 4);
    let fetched = sender()
        .send("7-5.1", &outcall, &allowing(&addr.ip().to_string()))
        .await;
    assert_eq!(fetched, Err(Unanswered::TooLarge));
}

#[tokio::test]
async fn a_server_that_does_not_answer_times_out() {
    let (addr, _serving) = server(None).await;
    let outcall = Request::new(Method::Get, &format!("http://{addr}/"), 4);
    // It waits no longer than it was told to last.
    let patient = Sender::new(Duration::from_secs(3_600)).unwrap();
    let hurried = patient.within(Duration::from_millis(500));
    let fetched = hurried
        .send("7-5.1", &outcall, &allowing(&addr.ip().to_string()))
        .await;
    assert_eq!(fetched, Err(Unanswered::TimedOut));
}

//= docs/apps.md#call-out-over-http
//# A name that resolves to a private address is refused; to call one, list the
//# address itself.
#[tokio::test]
async fn only_places_named_are_called_and_a_name_may_not_lead_inside() {
    let (addr, _serving) = server(Some("HTTP/1.1 204 No Content\r\n\r\n")).await;
    let port = addr.port();
    let to = |host: &str| Request::new(Method::Get, &format!("http://{host}:{port}/"), 4);
    let sender = sender();
    assert_eq!(
        sender
            .send(
                "7-5.1",
                &to("127.0.0.1"),
                &Allowed::by_host(Destinations::NONE)
            )
            .await,
        Err(Unanswered::Forbidden),
        "no place named"
    );
    assert_eq!(
        sender
            .send("7-5.1", &to("127.0.0.1"), &allowing("127.0.0.1:1"))
            .await,
        Err(Unanswered::Forbidden),
        "another port"
    );
    assert_eq!(
        sender
            .send("7-5.1", &to("localhost"), &allowing("localhost"))
            .await,
        Err(Unanswered::Forbidden),
        "a name that leads to this machine"
    );
    let unsupported = Request::new(Method::Get, &format!("ftp://127.0.0.1:{port}/"), 4);
    assert_eq!(
        sender
            .send("7-5.1", &unsupported, &allowing("127.0.0.1"))
            .await,
        Err(Unanswered::Failed),
        "neither http nor https"
    );
}

//= docs/shared-shards.md#run-apps
//# An address inside a private network is refused even if you list it
//= docs/shared-shards.md#run-apps
//# so is a port below 1024 other than 80 and 443
#[tokio::test]
async fn a_guest_s_places_are_those_of_the_web_alone() {
    let (addr, _serving) = server(Some("HTTP/1.1 204 No Content\r\n\r\n")).await;
    let guest = |places: &str| Allowed::by_guest(places.parse().unwrap());
    let sender = sender();
    let inside = Request::new(Method::Get, &format!("http://{addr}/"), 4);
    let sent = sender.send("a", &inside, &guest("127.0.0.1")).await;
    assert_eq!(sent, Err(Unanswered::Forbidden), "the node's own address");
    let hosted = sender.send("a", &inside, &allowing("127.0.0.1")).await;
    assert!(hosted.is_ok(), "which its host may name: {hosted:?}");

    let vet = async |port| guest("8.8.8.8").vetted("8.8.8.8", port).await;
    for port in [80, 443, 1024, 8443] {
        let there = SocketAddr::from(([8, 8, 8, 8], port));
        assert_eq!(vet(port).await, Ok(there), "{port}");
    }
    for port in [22, 25, 81, 442, 444, 1023] {
        assert_eq!(vet(port).await, Err(Unanswered::Forbidden), "{port}");
    }
    let named = allowing("8.8.8.8:25").vetted("8.8.8.8", 25).await;
    assert!(named.is_ok(), "of a host's");
}

#[test]
fn only_addresses_the_world_reaches_are_public() {
    let public = [
        "8.8.8.8",
        "1.1.1.1",
        "100.1.2.3",
        "100.128.0.1",
        "8.100.0.1",
        "2606:4700:4700::1111",
        "::ffff:8.8.8.8",
        "64:ff9b::808:808",
        "192.0.1.1",
        "198.17.0.1",
        "198.20.0.1",
        "197.18.0.1",
    ];
    for address in public {
        assert!(is_public(address.parse::<IpAddr>().unwrap()), "{address}");
    }
    let inside = [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "255.255.255.255",
        "240.0.0.1",
        "192.0.2.1",
        "224.0.0.1",
        "::1",
        "::",
        "fd00::1",
        "fe80::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "64:ff9b::a00:1",
        "192.0.0.192",
        "198.18.0.1",
        "198.19.255.1",
    ];
    for address in inside {
        assert!(!is_public(address.parse::<IpAddr>().unwrap()), "{address}");
    }
}

#[test]
fn a_url_that_names_no_port_means_the_scheme_s_own() {
    assert_eq!(Secure::Plain.port(), 80);
    assert_eq!(Secure::Tls.port(), 443);
}

#[test]
fn https_goes_over_tls_and_http_plain() {
    let of = |url: &str| Secure::of(&url.parse().unwrap());
    assert!(matches!(of("https://example.com/"), Some(Secure::Tls)));
    assert!(matches!(of("http://example.com/"), Some(Secure::Plain)));
    assert!(of("ftp://example.com/").is_none());
    assert!(of("/relative").is_none());
}

#[test]
fn each_method_goes_as_its_own_verb() {
    let methods = [
        Method::Get,
        Method::Head,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
    ];
    assert_eq!(
        methods.map(verb),
        [
            Verb::GET,
            Verb::HEAD,
            Verb::POST,
            Verb::PUT,
            Verb::PATCH,
            Verb::DELETE
        ]
        .map(Some)
    );
    assert_eq!(
        verb(Method::Query).as_ref().map(Verb::as_str),
        Some("QUERY"),
        "a method of its own"
    );
}

#[test]
fn a_sender_shows_how_long_it_waits() {
    let shown = format!("{:?}", Sender::new(Duration::from_secs(10)).unwrap());
    assert!(shown.starts_with("Sender { patience: 10s"), "{shown}");
}
