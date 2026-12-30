mod clients;

use hyper::Request;
use hyper::header::{COOKIE, HOST, HeaderMap, HeaderValue};

use oleaph_doors::{Network, Proxies};

use super::Moved;
use super::coming::{Coming, Way};

/// `request` as an answer is to see it, from `192.0.2.7` over TLS.
fn settled(request: Request<()>) -> Request<()> {
    let coming = Coming::from([192, 0, 2, 7].into(), Way::Edge, Proxies::default());
    coming.settled(request).0
}

fn header<'request>(request: &'request Request<()>, name: &str) -> Vec<&'request str> {
    let values = request.headers().get_all(name);
    values.iter().map(|value| value.to_str().unwrap()).collect()
}

#[test]
fn a_request_in_http_2_has_the_shape_of_one_in_http_1() {
    let request = Request::get("https://notes.default.apps.example:8443/a%20b?c=d")
        .header("host", "other.example")
        .header("cookie", "a=1")
        .header("cookie", "b=2; c=3")
        .header("cookie", "d=4")
        .body(())
        .unwrap();
    let settled = settled(request);
    assert_eq!(settled.uri(), "/a%20b?c=d");
    assert_eq!(
        header(&settled, HOST.as_str()),
        ["notes.default.apps.example:8443"]
    );
    assert_eq!(header(&settled, COOKIE.as_str()), ["a=1; b=2; c=3; d=4"]);

    let without = self::settled(Request::get("/").body(()).unwrap());
    assert_eq!(header(&without, COOKIE.as_str()), [""; 0]);
}

//= docs/https.md#https
//# An app sees who asks in `x-forwarded-for` and `x-forwarded-proto`, as the
//# node saw them. What a client writes there itself is dropped.
#[test]
fn a_request_says_whom_it_comes_from_as_the_server_saw_and_not_as_it_claims() {
    let request = settled(claiming());
    assert_eq!(header(&request, "x-forwarded-for"), ["192.0.2.7"]);
    assert_eq!(request.uri(), "/a");
    assert_eq!(header(&request, "host"), ["apps.example"]);
    assert_eq!(header(&request, "cookie"), ["a=1"]);
    assert_eq!(header(&request, "forwarded"), [""; 0]);
    assert_eq!(header(&request, "x-real-ip"), [""; 0]);
    assert_eq!(header(&request, "x-forwarded-proto"), ["https"]);
}

/// A request that says all there is to say of whom it comes from.
fn claiming() -> Request<()> {
    let request = Request::get("/a").header("host", "apps.example");
    let request = request.header("cookie", "a=1");
    let request = request.header("forwarded", "for=10.0.0.1");
    let request = request.header("x-forwarded-for", "198.51.100.1");
    let request = request.header("x-forwarded-for", "203.0.113.7, 10.0.0.2");
    let request = request.header("x-forwarded-proto", "http");
    request.header("x-real-ip", "10.0.0.1").body(()).unwrap()
}

/// What `claiming` says once it came from `peer`, where `10.0.0.0/8` are
/// proxies, and the network that it is taken to come from.
fn passed(peer: [u8; 4], way: Way) -> (Vec<String>, Option<Network>) {
    let coming = Coming::from(peer.into(), way, "10.0.0.0/8".parse().unwrap());
    let (request, network) = coming.settled(claiming());
    let names = [
        "x-forwarded-for",
        "x-forwarded-proto",
        "forwarded",
        "x-real-ip",
    ];
    let said = names.iter().flat_map(|name| header(&request, name));
    (said.map(str::to_owned).collect(), network)
}

//= docs/protection.md#behind-a-proxy
//# An app then sees that one address in `x-forwarded-for`.
#[test]
fn only_a_known_proxy_is_believed() {
    let network = |address: [u8; 4]| Network::of(address.into());
    let known = network([203, 0, 113, 7]);
    let said = |said: &[&str]| said.iter().map(|&said| said.to_owned()).collect::<Vec<_>>();
    assert_eq!(
        passed([10, 0, 0, 1], Way::Plain),
        (said(&["203.0.113.7", "http"]), known)
    );
    assert_eq!(
        passed([10, 0, 0, 1], Way::Edge),
        (said(&["203.0.113.7", "https"]), known)
    );
    let other = network([192, 0, 2, 7]);
    assert_eq!(
        passed([192, 0, 2, 7], Way::Plain),
        (said(&["192.0.2.7"]), other),
        "it is no proxy"
    );
}

#[test]
fn what_a_proxy_may_have_said_is_let_be_where_none_is_known() {
    let coming = Coming::from([192, 0, 2, 7].into(), Way::Plain, Proxies::default());
    let (request, network) = coming.settled(claiming());
    assert_eq!(request.headers(), claiming().headers());
    assert_eq!(network, Network::of([192, 0, 2, 7].into()));
}

/// Where a server whose edge is `moved` sends a request for `/a?b` of `host`.
fn sent(moved: Moved, host: &str) -> Option<String> {
    let mut headers = HeaderMap::new();
    let _none = headers.insert(HOST, HeaderValue::from_str(host).unwrap());
    let response = moved.answer(&"/a?b".parse().unwrap(), &headers);
    let location = response.headers().get("location")?.to_str().unwrap();
    assert_eq!(response.status(), 308);
    Some(location.to_owned())
}

#[test]
fn whoever_comes_without_tls_is_sent_to_the_port_browsers_reach_the_edge_by() {
    for (port, named) in [(None, ""), (Some(443), ""), (Some(8443), ":8443")] {
        for host in ["apps.example", "apps.example:80"] {
            let expected = format!("https://apps.example{named}/a?b");
            assert_eq!(sent(Moved::to(port), host), Some(expected));
        }
    }
    let edge = Moved::to(None);
    assert_eq!(sent(edge, "[::1]:80"), Some("https://[::1]/a?b".to_owned()));
    assert_eq!(sent(edge, "a/b"), None, "no host");
    let nameless = edge.answer(&"/".parse().unwrap(), &HeaderMap::new());
    assert_eq!(nameless.status(), 400);
}
