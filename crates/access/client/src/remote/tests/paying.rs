//! What a leader does with calls of apps that await the answer to a payment.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join;
use oleaph_consensus::Route;
use oleaph_logs::RequestId;
use oleaph_storage::{
    Answers, AppName, Body, Call as Called, Calling, Command, Deadline, Install, Interpret,
    Interpreted, Language, Library, Method, Outcome, Request, Response, UNSENT, Want, Wanted,
    WriteBatch, interpret_with,
};
use tokio::time::Instant;

use super::{Call, Fake, Reply, answer};
use crate::remote::Stopped;

/// An app whose procedure does what its arguments say: `read k`, `write k`,
/// `pay`, `look`, or `free k`, which ends the call unless nobody has `k`.
struct Shop;

/// What the key `name` of the app is.
fn key(name: &[u8]) -> Vec<u8> {
    [b"app/shop/", name].concat()
}

/// The request that a call makes by `method`.
fn request(method: Method) -> Request {
    Request::new(method, "http://s/", 1)
}

impl Shop {
    /// What one `step` of a call comes to, if the call ends there.
    fn step(call: &Called, session: &mut Calling<'_, '_>, step: &[u8]) -> Option<Interpreted> {
        let mut words = step.split(|byte| *byte == b' ');
        let (what, name) = (words.next()?, words.next().unwrap_or_default());
        let asked = match what {
            b"read" => {
                let _read = session.value(&key(name)).ok()?;
                return None;
            }
            b"write" => {
                session.write(WriteBatch::new().put(key(name), "x"));
                return None;
            }
            b"free" => {
                let taken = session.value(&key(name)).ok()?;
                return taken.map(|_| Interpreted::Replied(b"taken".to_vec()));
            }
            b"pay" => request(Method::Post),
            _ => request(Method::Get),
        };
        let want = Want::of(&asked, 0).unwrap();
        if call
            .answers()
            .and_then(|answers| answers.to(want))
            .is_some()
        {
            return None;
        }
        session.want(Wanted::new(vec![(want, asked)]));
        Some(Interpreted::Failed(UNSENT.into()))
    }
}

impl Interpret for Shop {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Called,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let mut steps = call.args().iter();
        let ended = steps.find_map(|step| Self::step(call, session, step));
        ended.unwrap_or_else(|| Interpreted::Replied(b"done".to_vec()))
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// A leader that has the app.
fn leader() -> Fake {
    let _given = interpret_with(Language::Wasm, Arc::new(Shop));
    let fake = Fake::new(Route::Here).watching();
    let body = b"shop".to_vec();
    let app: AppName = "shop".parse().unwrap();
    let installed = fake.apply(Command::Install(Install::App { app, body }));
    assert!(matches!(installed, Outcome::Committed(_)), "{installed:?}");
    fake
}

/// The call of the number `number` that does `steps`, which nobody sends the
/// requests of.
fn unsent(number: u8, steps: &[&str]) -> Called {
    let args = steps.iter().map(|step| step.as_bytes().to_vec()).collect();
    let app = "shop".parse().unwrap();
    let call = Called::app(app, b"do".to_vec(), Vec::new(), args);
    call.numbered(RequestId::hashed([number; 16]))
}

/// The same, whose requests are sent.
fn call(number: u8, steps: &[&str]) -> Called {
    unsent(number, steps).hearing(Answers::default())
}

async fn make(fake: &Fake, call: Called) -> Reply {
    answer(fake, Call::Propose(Command::Call(call))).await
}

/// `call` again, once it was answered what `reply` says that it wants.
fn answered(call: &Called, reply: &Reply) -> Called {
    let Reply::Stopped(Stopped::Wants(wanted)) = reply else {
        panic!("it awaits nothing: {reply:?}");
    };
    let mut answers = call.answers().unwrap().clone().after(wanted);
    for (want, _, _) in wanted.requests() {
        let response = Response::new(200, Vec::new(), Vec::new());
        answers.hear(want, Deadline::from_millis(1), Ok(response));
    }
    call.clone().hearing(answers)
}

/// What a call replied that came to something.
fn said(reply: &Reply) -> String {
    let Reply::Applied(Outcome::Called { reply, .. }) = reply else {
        panic!("it came to nothing: {reply:?}");
    };
    match reply {
        Interpreted::Replied(said) | Interpreted::Failed(said) => {
            String::from_utf8_lossy(said).into_owned()
        }
        other => panic!("{other:?}"),
    }
}

/// Whether the call awaits an answer.
fn is_sent(reply: &Reply) -> bool {
    matches!(reply, Reply::Stopped(Stopped::Wants(_)))
}

const IN_THE_WAY: Reply = Reply::Stopped(Stopped::InTheWay);

#[tokio::test(start_paused = true)]
async fn who_wants_what_one_pays_for_waits_until_it_is_written() {
    let fake = leader();
    let steps = ["read price", "free a1", "write a1", "pay"];
    let (ann, bob) = (call(1, &steps), call(2, &steps));
    let paying = make(&fake, ann.clone()).await;
    assert!(is_sent(&paying), "{paying:?}");

    let began = Instant::now();
    assert_eq!(make(&fake, bob.clone()).await, IN_THE_WAY, "asks again");
    assert_eq!(began.elapsed(), Duration::from_secs(1), "waited here first");

    let (cat, dan) = (
        call(3, &["read price", "write b1", "pay"]),
        call(4, &["read price"]),
    );
    let apart = make(&fake, cat.clone()).await;
    assert!(is_sent(&apart), "both only read the price: {apart:?}");
    assert_eq!(said(&make(&fake, dan).await), "done", "so does a reader");
    let writes = call(5, &["write price"]);
    assert_eq!(make(&fake, writes).await, IN_THE_WAY, "both read it");
    let other = call(6, &["write c1"]);
    assert_eq!(said(&make(&fake, other).await), "done", "nobody has it");

    let paid = async { said(&make(&fake, answered(&ann, &paying)).await) };
    let (waited, paid) = join(make(&fake, bob), paid).await;
    assert_eq!(paid, "done");
    assert_eq!(said(&waited), "taken", "it pays for nothing");
    assert_eq!(said(&make(&fake, answered(&cat, &apart)).await), "done");
    let free = make(&fake, call(7, &["write price"])).await;
    assert_eq!(said(&free), "done", "nothing is held any more");
}

#[tokio::test(start_paused = true)]
async fn what_a_call_that_never_comes_back_held_runs_out() {
    let fake = leader();
    let paying = make(&fake, call(1, &["write a1", "pay"])).await;
    assert!(is_sent(&paying), "{paying:?}");
    let writes = call(2, &["write a1"]);
    assert_eq!(make(&fake, writes.clone()).await, IN_THE_WAY);
    tokio::time::advance(Duration::from_secs(15)).await;
    assert_eq!(said(&make(&fake, writes).await), "done");
}

#[tokio::test(start_paused = true)]
async fn a_request_that_only_reads_holds_nothing() {
    let fake = leader();
    let looks = call(1, &["write a1", "look"]);
    let looking = make(&fake, looks.clone()).await;
    assert!(is_sent(&looking), "{looking:?}");
    let writes = make(&fake, call(2, &["write a1"])).await;
    assert_eq!(said(&writes), "done");
    assert_eq!(said(&make(&fake, answered(&looks, &looking)).await), "done");
}

#[tokio::test(start_paused = true)]
async fn a_call_fails_at_a_request_that_nobody_sends() {
    let fake = leader();
    for _ in 0..2 {
        let reply = make(&fake, unsent(1, &["write a1", "pay"])).await;
        assert_eq!(said(&reply).as_bytes(), UNSENT);
    }
    let writes = make(&fake, call(2, &["free a1", "write a1"])).await;
    assert_eq!(said(&writes), "done", "it wrote and holds nothing");
}

#[tokio::test(start_paused = true)]
async fn two_that_want_what_the_other_holds_do_not_wait_for_ever() {
    let fake = leader();
    let first = call(1, &["write a1", "pay", "write b1", "look"]);
    let second = call(2, &["write b1", "pay", "write a1", "look"]);
    let (one, two) = (
        make(&fake, first.clone()).await,
        make(&fake, second.clone()).await,
    );
    let (one, two) = (answered(&first, &one), answered(&second, &two));
    let (ended, other) = join(make(&fake, one.clone()), make(&fake, two.clone())).await;
    assert!(is_sent(&ended) && is_sent(&other), "{ended:?} {other:?}");
    let (ended, other) = (answered(&one, &ended), answered(&two, &other));
    assert_eq!(said(&make(&fake, ended).await), "done");
    assert_eq!(said(&make(&fake, other).await), "done");
}
