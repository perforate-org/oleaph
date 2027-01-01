//! Calls of apps that stop for the answers to HTTP requests, which the client
//! sends.

use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Answers, Call as Called, Command, Deadline, Destinations, Fetched, Interpreted, Metered,
    Method, Outcome, Reads, Request, Response, Stamp, Version, Want, Wanted,
};
use parking_lot::Mutex;

use super::{Call, Direct, Error, Reply, Scripted};
use crate::Fetches;
use crate::remote::Stopped;
use crate::shards::results::Later;

/// What was sent: to which places, by what name, where to, and how long the
/// answer may take.
type Sent = (Destinations, String, Box<str>, Duration);

/// Answers each request with its URL.
#[derive(Debug, Default)]
struct Echo(Mutex<Vec<Sent>>);

impl Fetches for Echo {
    fn fetch<'of>(
        &'of self,
        places: &'of Destinations,
        (name, request): (String, &'of Request),
        patience: Duration,
    ) -> Later<'of, Fetched> {
        let url = request.url();
        self.0
            .lock()
            .push((places.clone(), name, url.into(), patience));
        let response = Response::new(200, Vec::new(), url.as_bytes().to_vec());
        Box::pin(std::future::ready(Ok(response)))
    }
}

fn request(nth: usize) -> (Want, Request) {
    let request = Request::new(Method::Post, &format!("http://s/{nth}"), 1);
    (Want::of(&request, 0).unwrap(), request)
}

fn places() -> Destinations {
    "s".parse().unwrap()
}

/// It wants the requests `nths`.
fn wants(nths: std::ops::Range<usize>) -> Reply {
    let wanted = Wanted::new(nths.map(request).collect()).to(places());
    Reply::Stopped(Stopped::Wants(Box::new(wanted)))
}

const IN_THE_WAY: Reply = Reply::Stopped(Stopped::InTheWay);

fn replied() -> Reply {
    Reply::Applied(Outcome::Called {
        at: Stamp::new(Version::new(5), Deadline::ZERO),
        reply: Interpreted::Replied(b"done".to_vec()),
        burned: 7,
    })
}

fn call() -> Called {
    Called::app(
        "shop".parse().unwrap(),
        b"buy".to_vec(),
        Vec::new(),
        Vec::new(),
    )
}

fn made(shards: &Scripted, echo: &Echo) -> Result<Metered, Error> {
    let direct = Direct::new(shards).fetching(Some(echo));
    let call = call();
    let ran = direct.run_metered(SpaceId::DEFAULT, &call, Reads::default());
    ran.now_or_never().expect("ready")
}

/// The answers that each call carried.
fn carried(shards: &Scripted) -> Vec<Option<Answers>> {
    let calls = shards.calls.lock();
    let carried = calls.iter().map(|call| match call {
        Call::Propose(Command::Call(call)) => call.answers().cloned(),
        other => panic!("{other:?}"),
    });
    carried.collect()
}

#[test]
fn a_call_is_made_again_with_the_answers_to_what_it_wants() {
    let shards = Scripted::new([wants(0..2), IN_THE_WAY, wants(2..3), replied()]);
    let echo = Echo::default();
    let ran = made(&shards, &echo).unwrap();
    assert_eq!(ran.into_reply(), Interpreted::Replied(b"done".to_vec()));
    let sent = echo.0.lock();
    let urls: Vec<_> = sent.iter().map(|(_, _, url, _)| &**url).collect();
    assert_eq!(urls, ["http://s/0", "http://s/1", "http://s/2"]);
    for (to, _, _, patience) in &*sent {
        assert_eq!((to, patience.as_secs()), (&places(), 10));
    }
    let carried = carried(&shards);
    let heard = carried.iter().flatten().map(Answers::count);
    assert_eq!(heard.collect::<Vec<_>>(), [0, 2, 2, 3]);
    let last = carried.last().unwrap().as_ref().unwrap();
    let (at, answer) = last.to(request(2).0).unwrap();
    assert_eq!(at, Deadline::from_millis(100));
    let (_, _, body) = answer.clone().unwrap().into_parts();
    assert_eq!(body, b"http://s/2");
    let calls = shards.calls.lock();
    let numbers = calls.iter().map(|call| match call {
        Call::Propose(Command::Call(call)) => call.request(),
        _ => None,
    });
    let mut numbers: Vec<_> = numbers.collect();
    numbers.dedup();
    assert!(matches!(&numbers[..], [Some(_)]), "one call: {numbers:?}");
}

//= docs/apps.md#await-the-answer
//# A call sends at most 16 requests, and waits at most 30 seconds in all.
#[test]
fn a_call_sends_no_more_requests_than_it_may() {
    let most = Wanted::MOST;
    let shards = Scripted::new([wants(0..most), replied()]);
    assert!(made(&shards, &Echo::default()).is_ok(), "as many");
    let shards = Scripted::new([wants(0..most), wants(most..most + 1)]);
    let echo = Echo::default();
    let Interpreted::Failed(why) = made(&shards, &echo).unwrap().into_reply() else {
        panic!("it sent one more");
    };
    let why = String::from_utf8(why).unwrap();
    assert_eq!(why, "ERR the app sent more than 16 HTTP requests in a call");
    assert_eq!(echo.0.lock().len(), most, "none of those past it");
}

#[test]
fn a_call_that_others_hold_back_is_made_again_for_half_a_minute() {
    let mut shards = Scripted::new(std::iter::repeat_n(IN_THE_WAY, 100));
    shards.takes = Duration::from_secs(1);
    let ran = made(&shards, &Echo::default());
    assert_eq!(ran.unwrap_err(), Error::Contended);
    assert_eq!(shards.calls.lock().len(), 30);
}

//= docs/apps.md#await-the-answer
//# A call sends at most 16 requests, and waits at most 30 seconds in all.
#[test]
fn a_request_waits_no_longer_than_its_call_may_take() {
    let mut shards = Scripted::new([wants(0..1), wants(1..2), wants(2..3), replied()]);
    shards.takes = Duration::from_secs(9);
    let echo = Echo::default();
    assert!(made(&shards, &echo).is_ok());
    let sent = echo.0.lock();
    let patience: Vec<_> = sent.iter().map(|sent| sent.3.as_secs()).collect();
    assert_eq!(patience, [10, 10, 3]);
}

//= docs/apps.md#await-the-answer
//# It works only while the app answers an HTTP request, on one shard of a
//# `cft` space.
#[test]
fn a_call_carries_answers_only_where_they_are_sent_for() {
    let shards = Scripted::new([replied()]);
    let call = call();
    let ran = Direct::new(&shards).run_call(SpaceId::DEFAULT, &call);
    assert!(ran.now_or_never().unwrap().is_ok());
    assert_eq!(carried(&shards), [None], "nobody sends them");
    let mut shards = Scripted::new([replied()]);
    shards.assurance = Some(Assurance::Bft);
    assert!(made(&shards, &Echo::default()).is_ok());
    assert_eq!(carried(&shards), [None], "its members each run it");
}
