//! Calls of apps that stop for the answers to HTTP requests, which the client
//! sends.

use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Answers, Asking, Call as Called, Chance, Command, Deadline, Destinations, Fetched, Interpreted,
    Metered, Method, Outcome, Reads, Request, Response, Stamp, Version, Wanted,
};
use parking_lot::Mutex;

use super::{Call, Direct, Error, Reply, Scripted};
use crate::Fetches;
use crate::remote::Stopped;
use crate::shards::fetching::Fetching;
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

fn request(nth: usize) -> Request {
    Request::new(Method::Post, &format!("http://s/{nth}"), 1)
}

fn places() -> Destinations {
    "s".parse().unwrap()
}

/// It wants the requests `nths`.
fn wants(nths: std::ops::Range<usize>) -> Reply {
    let mut asking = Asking::default();
    nths.for_each(|nth| assert!(asking.ask(request(nth)).unwrap().is_none()));
    let wanted = Box::new(asking.wanted().unwrap());
    Reply::Stopped(Stopped::Wants(wanted, places()))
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
    let carried = |call: &Call| {
        let Call::Propose(Command::Call(call)) = call else {
            panic!("{call:?}");
        };
        call.answers().cloned()
    };
    shards.calls.lock().iter().map(carried).collect()
}

#[test]
fn a_call_is_made_again_with_the_answers_to_what_it_wants() {
    let shards = Scripted::new([wants(0..2), IN_THE_WAY, wants(2..3), replied()]);
    let echo = Echo::default();
    let ran = made(&shards, &echo).unwrap();
    assert_eq!(ran.into_reply(), Interpreted::Replied(b"done".to_vec()));
    let sent = echo.0.lock().clone();
    let urls: Vec<_> = sent.iter().map(|(_, _, url, _)| &**url).collect();
    assert_eq!(urls, ["http://s/0", "http://s/1", "http://s/2"]);
    for (to, _, _, patience) in &sent {
        assert_eq!((to, patience.as_secs()), (&places(), 10));
    }
    let carried = carried(&shards);
    let has = |answers: &Answers, nth| {
        let mut asking = Asking::new(Some(answers.clone()));
        asking.ask(request(nth)).unwrap()
    };
    let count = |answers: &Answers| (0..3).filter_map(|nth| has(answers, nth)).count();
    let heard = carried.iter().flatten().map(count);
    assert_eq!(heard.collect::<Vec<_>>(), [0, 2, 2, 3]);
    let last = carried.last().unwrap().as_ref().unwrap();
    let (at, answer) = has(last, 2).unwrap();
    assert_eq!(at, Deadline::from_millis(100));
    let (_, _, body) = answer.unwrap().into_parts();
    assert_eq!(body, b"http://s/2");
    let number = |call: &Call| {
        let Call::Propose(Command::Call(call)) = call else {
            return None;
        };
        call.request()
    };
    let chance = |call: &Call| {
        let Call::Propose(Command::Call(call)) = call else {
            panic!("{call:?}");
        };
        let Chance::Drawn(value) = call.fresh_chance().unwrap() else {
            panic!("{call:?}");
        };
        value
    };
    let drawn = |of: &Scripted| {
        let mut all: Vec<_> = of.calls.lock().iter().map(chance).collect();
        all.dedup();
        all
    };
    let others = Scripted::new([replied()]);
    let _ran = made(&others, &echo).unwrap();
    let (all, another) = (drawn(&shards), drawn(&others));
    assert_eq!(all.len(), 1, "it draws the same each time");
    assert_ne!(all, another, "as no other does");
    let mut numbers: Vec<_> = shards.calls.lock().iter().map(number).collect();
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
    let past = Scripted::new([wants(0..most), wants(most..most + 1)]);
    let echo = Echo::default();
    let Interpreted::Failed(why) = made(&past, &echo).unwrap().into_reply() else {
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
    let sent = echo.0.lock().clone();
    let patience: Vec<_> = sent.iter().map(|sent| sent.3.as_secs()).collect();
    assert_eq!(patience, [10, 10, 3]);
}

/// It wants the answer of a model.
fn wants_model() -> Reply {
    let mut asking = Asking::default();
    let model = Request::new(Method::Post, "http://models.internal/v1/messages", 1);
    assert!(asking.ask(model).unwrap().is_none());
    let wanted = Box::new(asking.wanted().unwrap());
    Reply::Stopped(Stopped::Wants(wanted, places()))
}

/// How many seconds each of the requests that `wants` ask for may take, which
/// take 9 each.
fn patience(wants: impl IntoIterator<Item = Reply>) -> Vec<u64> {
    let mut shards = Scripted::new(wants.into_iter().chain([replied()]));
    shards.takes = Duration::from_secs(9);
    let echo = Echo::default();
    assert!(made(&shards, &echo).is_ok());
    let sent = echo.0.lock();
    sent.iter().map(|sent| sent.3.as_secs()).collect()
}

//= docs/apps.md#ask-a-model
//# A call that asks a model waits at most 5 minutes in all, and nothing else
//# waits for it meanwhile.
//= docs/apps.md#ask-a-model
//# once it has sent another server a `POST` it waits at most 30 seconds more.
#[test]
fn a_call_that_asks_a_model_may_take_longer_until_others_wait_for_it() {
    let asks = || [wants_model(), wants_model()];
    assert_eq!(patience(asks()), [291, 282]);
    let after = asks().into_iter().chain([wants(0..1), wants_model()]);
    assert_eq!(patience(after), [291, 282, 10, 21]);
    let before = [wants(0..1), wants_model()];
    assert_eq!(patience(before), [10, 12]);
}

//= docs/apps.md#await-the-answer
//# It works only while the app answers an HTTP request, in a `cft` space.
#[test]
fn a_call_carries_answers_only_where_they_are_sent_for() {
    let shards = Scripted::new([replied()]);
    let call = call();
    let ran = Direct::new(&shards).run_call(SpaceId::DEFAULT, &call);
    assert!(ran.now_or_never().unwrap().is_ok());
    assert_eq!(carried(&shards), [None], "nobody sends them");
    let mut ledger = Scripted::new([replied()]);
    ledger.assurance = Some(Assurance::Bft);
    assert!(made(&ledger, &Echo::default()).is_ok());
    assert_eq!(carried(&ledger), [None], "its members each run it");
}

/// What nobody tells the end of is made again only if it paid, and is known by
/// the daemon's call that it came of.
#[test]
fn a_call_outlives_an_error_once_it_paid_if_it_runs_once() {
    let shards = Scripted::new([]);
    let echo = Echo::default();
    let named: oleaph_storage::DaemonName = "bot".parse().unwrap();
    let turn = oleaph_storage::DaemonTurn::new(1, 1, 1);
    let caused = oleaph_storage::DaemonCall::new(named.clone(), turn, [1; 32]);
    let now = Deadline::from_millis(100);
    let late = now.after(Duration::from_secs(30));
    let outlives = |call, method, (error, at)| {
        let mut fetching = Fetching::new(&echo, (call, Chance::Call), now);
        let mut asking = Asking::default();
        let asked = asking.ask(Request::new(method, "http://s/", 1));
        assert!(asked.unwrap().is_none());
        let wanted = asking.wanted().unwrap();
        let to = places();
        let sent = fetching.send(&shards, (&wanted, &to));
        assert!(matches!(sent.now_or_never(), Some(Ok(()))));
        fetching.outlives(&error, at)
    };
    let daemon = || call().from_daemon(named.clone(), Some(caused.clone()));
    for error in [Error::Uncertain, Error::Unanswered, Error::Contended] {
        assert!(outlives(daemon(), Method::Post, (error, now)));
    }
    let lost = || (Error::Unanswered, now);
    assert!(!outlives(daemon(), Method::Get, lost()));
    assert!(!outlives(call(), Method::Post, lost()));
    assert!(!outlives(daemon(), Method::Post, (Error::TooLarge, now)));
    assert!(!outlives(daemon(), Method::Post, (Error::Unanswered, late)));
}

#[test]
fn a_call_that_paid_nothing_and_is_not_answered_is_not_made_again() {
    let shards = Scripted::new([]);
    let came = made(&shards, &Echo::default());
    assert_eq!(came.unwrap_err(), Error::Uncertain);
    assert_eq!(shards.calls.lock().len(), 1);
}
