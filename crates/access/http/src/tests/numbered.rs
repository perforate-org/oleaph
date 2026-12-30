//! The numbers of requests, which their calls carry and their answers tell.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use oleaph_doors::Network;
use oleaph_logs::{Moment, RequestId};
use oleaph_storage::Call;

use crate::asked::numbered::called;
use crate::asked::rates::Tab;

use super::{Echo, GAMES, NOW, exchange, request, request_with, signer_of, soon};

/// The number that `response` tells.
fn told(response: &str) -> RequestId {
    let mut heads = response.lines().take_while(|line| !line.is_empty());
    let numbers: Vec<&str> = heads
        .by_ref()
        .filter_map(|line| line.strip_prefix("oleaph-request: "))
        .collect();
    let [number] = numbers.as_slice() else {
        panic!("one number: {response}");
    };
    number.parse().unwrap()
}

//= docs/apps.md#read-its-logs
//# An answer over HTTP tells the number of its request in the header `oleaph-request`
#[tokio::test]
async fn an_answer_tells_the_number_that_the_call_was_given() {
    let apps = Arc::new(Echo::default());
    let mut before = Vec::new();
    for (method, target, body) in [
        ("POST", "/games/site/notes", "hi"),
        // One that gives no response, and one that no shard answers.
        ("POST", "/games/site/notes", "teapot"),
        ("POST", "/games/site/notes", "down"),
        ("GET", "/games/shop/stock?arg=7", ""),
        ("POST", "/games/shop/buy", "fail"),
    ] {
        let response = exchange(&apps, &request(method, target, body)).await;
        let number = told(&response);
        assert_eq!(number.at(), Some(Moment::from_millis(NOW)), "{response}");
        assert!(!before.contains(&number), "one of its own: {response}");
        assert_eq!(apps.numbers().last(), Some(&Some(number)), "{response}");
        before.push(number);
    }
}

#[tokio::test]
async fn a_signed_update_has_the_number_of_its_delivery() {
    let apps = Arc::new(Echo::default());
    let (signer, _) = signer_of(1);
    let target = "/games/shop/buy?arg=7";
    let headers = signer
        .headers((&hyper::Method::POST, "x", target), b"", soon())
        .unwrap();
    let buying = request_with("POST", target, "", &headers);
    let first = told(&exchange(&apps, &buying).await);
    assert_eq!(told(&exchange(&apps, &buying).await), first, "sent again");
    assert_eq!(first.at(), None, "made of what was signed");
    assert_eq!(apps.numbers(), [Some(first); 2]);
}

#[tokio::test]
async fn what_calls_no_app_has_no_number() {
    let apps = Arc::new(Echo::default());
    for target in ["/other/shop/buy", "/games/shop"] {
        let response = exchange(&apps, &request("GET", target, "")).await;
        assert!(!response.contains("oleaph-request"), "{response}");
    }
}

#[tokio::test]
async fn a_call_says_where_it_is_asked_for_from() {
    let apps = Echo::default();
    let from = Network::of(IpAddr::from(Ipv4Addr::new(198, 51, 100, 1))).unwrap();
    for tab in [Tab::of(Some(from)), Tab::of(None)] {
        let shop = "shop".parse().unwrap();
        let call = Call::app(shop, Vec::new(), Vec::new(), Vec::new());
        let (_, ran) = called(&apps, (GAMES, call), &tab).await;
        assert!(ran.is_ok(), "{ran:?}");
    }
    let calls = apps.calls.lock().unwrap().clone();
    let senders: Vec<_> = calls.iter().map(|(_, call)| call.sender()).collect();
    assert!(matches!(senders[..], [Some(_), None]), "{senders:?}");
}
