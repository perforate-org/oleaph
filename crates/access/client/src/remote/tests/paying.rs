//! What a leader does with calls of apps that await the answer to a payment.

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::future::join;
use oleaph_consensus::Route;
use oleaph_logs::RequestId;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Answers, Call as Called, Command, Deadline, Delivery, Destinations, Draft, Interpreted, Level,
    MessageId, Outcome, Outline, Part, Prepare, Primary, Response, TxnId, UNSENT, WriteBatch,
};
use oleaph_watches::Footing;
use tokio::time::Instant;

use super::{Call, Fake, Reply, answer, left, with_app};
use crate::fixture::{self, know};
use crate::remote::{Asked, Grasp, Holding, Stopped};

/// A leader that has the app.
fn leader() -> Fake {
    know();
    with_app(Fake::new(Route::Here).watching(), b"shop")
}

/// The call of the number `number` that does `steps`, which nobody sends the
/// requests of.
fn unsent(number: u8, steps: &[&str]) -> Called {
    fixture::call("steps", steps).numbered(RequestId::hashed([number; 16]))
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
    let Reply::Stopped(Stopped::Wants(wanted, _)) = reply else {
        panic!("it awaits nothing: {reply:?}");
    };
    let mut answers = call.answers().unwrap().clone().after(wanted).unwrap();
    for (want, _, _) in wanted.requests() {
        let response = Response::new(200, Vec::new(), Vec::new());
        answers.extend([(want, Deadline::from_millis(1), Ok(response))]);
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
    matches!(reply, Reply::Stopped(Stopped::Wants(..)))
}

const IN_THE_WAY: Reply = Reply::Stopped(Stopped::InTheWay);

//= docs/apps.md#await-the-answer
//# no other call writes a key that this one read or wrote, and none that may
//# write reads a key that this one wrote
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

#[tokio::test(start_paused = true)]
async fn an_app_that_pays_before_it_writes_is_warned() {
    let _before = fixture::logged("steps");
    let fake = leader();
    for (number, steps, warned) in [
        (1, ["free early1", "pay", "write early1"], Some("early1 ")),
        (2, ["free early2", "write early2", "pay"], None),
        (3, ["free early3", "look", "write early3"], None),
        (4, ["free early", "pay", "write early4"], None),
    ] {
        let call = call(number, &steps);
        let paying = make(&fake, call.clone()).await;
        assert_eq!(said(&make(&fake, answered(&call, &paying)).await), "done");
        let logged = fixture::logged("steps");
        let lines = logged.iter().flat_map(|(_, entry)| entry.lines().iter());
        let warnings: Vec<_> = lines.filter(|line| line.text().contains("early")).collect();
        let Some(key) = warned else {
            assert!(warnings.is_empty(), "{steps:?}: {warnings:?}");
            continue;
        };
        let [warning] = warnings.as_slice() else {
            panic!("once: {warnings:?}");
        };
        assert_eq!(warning.level(), Level::Warn);
        assert!(warning.text().starts_with(key), "{warning:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_first_who_pays_holds_what_it_only_read() {
    let fake = leader();
    let paying = make(&fake, call(1, &["read price", "pay"])).await;
    assert!(is_sent(&paying), "{paying:?}");
    let writes = call(2, &["write price"]);
    assert_eq!(make(&fake, writes).await, IN_THE_WAY);
}

#[tokio::test(start_paused = true)]
async fn one_that_is_written_without_a_try_is_sent_too() {
    let fake = leader();
    let writes = make(&fake, call(1, &["write a1"])).await;
    assert_eq!(said(&writes), "done", "so the next is not tried first");
    let buys = call(2, &["write b1", "pay"]);
    let paying = make(&fake, buys.clone()).await;
    assert!(is_sent(&paying), "{paying:?}");
    assert_eq!(said(&make(&fake, answered(&buys, &paying)).await), "done");
}

#[tokio::test(start_paused = true)]
async fn a_message_is_written_down_while_another_pays() {
    let fake = leader();
    let paying = make(&fake, call(1, &["write a1", "pay"])).await;
    assert!(is_sent(&paying), "{paying:?}");
    let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(9));
    let message = unsent(2, &["free b1"]).delivering(delivery);
    assert_eq!(said(&make(&fake, message.clone()).await), "done");
    assert_eq!(said(&make(&fake, call(3, &["write b1"])).await), "done");
    let again = make(&fake, message).await;
    assert_eq!(said(&again), "done", "what it came to the first time");
}

#[tokio::test(start_paused = true)]
async fn one_is_tried_once_however_much_is_held() {
    let fake = leader();
    let paying = make(&fake, call(1, &["write a1", "pay"])).await;
    assert!(is_sent(&paying), "{paying:?}");
    // What the last call comes to does not say that the next writes.
    assert_eq!(said(&make(&fake, call(2, &["read b1"])).await), "done");
    let before = fake.reads.load(Ordering::Relaxed);
    let writes = make(&fake, call(3, &["write b1"])).await;
    assert_eq!(said(&writes), "done");
    let tries = fake.reads.load(Ordering::Relaxed).checked_sub(before);
    assert_eq!(tries, Some(1));
}

#[tokio::test(start_paused = true)]
async fn what_a_call_awaits_that_the_shard_does_not_hold_all_of_is_not_sent() {
    let fake = leader();
    // To the shard, which ends before it, z1 is free whatever another has there.
    let args = ["free z1", "write z1", "pay"].map(|step| step.as_bytes().to_vec());
    let elsewhere = vec![b"z".to_vec()];
    let buys = Called::app(fixture::shop(), b"steps".to_vec(), elsewhere, args.into());
    let buys = buys.numbered(RequestId::hashed([1; 16]));
    let told = make(&fake, buys.hearing(Answers::default())).await;
    assert_eq!(told, Reply::Misrouted(left()));
}

#[tokio::test(start_paused = true)]
async fn a_call_without_a_number_waits_too() {
    let fake = leader();
    let paying = make(&fake, call(1, &["write a1", "pay"])).await;
    assert!(is_sent(&paying), "{paying:?}");
    for _ in 0..2 {
        let writes = fixture::call("steps", &["write a1"]);
        assert_eq!(make(&fake, writes).await, IN_THE_WAY);
    }
}

/// The part of a call across shards that read `read`, as it is in `fake`, and
/// wrote `written`.
fn part(fake: &Fake, read: &[&str], written: &[&str]) -> Part {
    let mut draft = Draft::new(fake.state.lock().unwrap().kv().version());
    for key in read {
        draft.note_read(key.as_bytes());
    }
    for key in written {
        draft.put(*key, "x");
    }
    draft.into_part(SpaceId::DEFAULT)
}

/// The command that prepares `part` for the transaction `txn`.
fn prepares(txn: u128, part: Part) -> Command {
    let primary = Primary::new(SpaceId::DEFAULT, b"a".to_vec());
    let outline = Outline::alone(&part).unwrap();
    let until = Deadline::from_millis(1_000);
    Command::Prepare(Prepare::new(TxnId::new(txn), primary, until, outline, part))
}

/// What the leader answers the call of the number `number` that `asked`.
async fn hold(fake: &Fake, (number, footing): (u8, Footing), asked: Asked) -> Reply {
    let number = RequestId::hashed([number; 16]);
    let holding = Holding::new((number, footing), asked);
    answer(fake, Call::Hold(Box::new(holding))).await
}

const ANN: (u8, Footing) = (1, Footing::New);
const BOB: (u8, Footing) = (2, Footing::New);

fn stands() -> Reply {
    Reply::Grasped(Grasp::Stands(Destinations::default()))
}

fn barred(by: u8) -> Reply {
    Reply::Grasped(Grasp::Barred(RequestId::hashed([by; 16])))
}

const DONE: Reply = Reply::Grasped(Grasp::Done);

#[tokio::test(start_paused = true)]
async fn a_leader_holds_what_a_call_touched_if_it_stands() {
    let fake = Fake::new(Route::Here).watching();
    let wants = part(&fake, &["a"], &["b"]);
    let taken = hold(&fake, ANN, Asked::Take(wants.clone())).await;
    assert_eq!(taken, stands());
    let late = hold(&fake, BOB, Asked::Take(wants.clone())).await;
    assert_eq!(late, barred(1), "it writes b");
    let none = part(&fake, &[], &[]);
    let asks = hold(&fake, BOB, Asked::Take(none)).await;
    assert_eq!(asks, stands(), "only where it may call out to");
    assert_eq!(hold(&fake, ANN, Asked::Release).await, DONE);
    let holds = fake.watches.as_ref().unwrap().holds();
    assert!(holds.is_empty(), "nothing was held for who touched nothing");

    let _put = fake.apply(Command::Kv(WriteBatch::new().put("a", "new")));
    let changed = hold(&fake, BOB, Asked::Take(wants)).await;
    assert!(matches!(changed, Reply::Refused(_)), "{changed:?}");
    let elsewhere = part(&fake, &["z"], &[]);
    let moved = hold(&fake, BOB, Asked::Take(elsewhere)).await;
    assert_eq!(moved, Reply::Misrouted(left()));
}

#[tokio::test(start_paused = true)]
async fn what_a_call_wrote_is_prepared_unless_another_holds_it() {
    let fake = Fake::new(Route::Here).watching();
    let wants = part(&fake, &[], &["b"]);
    assert_eq!(hold(&fake, ANN, Asked::Take(wants.clone())).await, stands());
    let writes = |txn| Asked::Write(prepares(txn, wants.clone()));
    let before = fake.state.lock().unwrap().kv().version();
    assert_eq!(hold(&fake, BOB, writes(2)).await, barred(1));
    let after = fake.state.lock().unwrap().kv().version();
    assert_eq!(after, before, "its log took nothing");
    let wrote = hold(&fake, ANN, writes(1)).await;
    assert!(
        matches!(wrote, Reply::Applied(Outcome::Prepared { .. })),
        "{wrote:?}"
    );
    let other = Asked::Write(Command::Kv(WriteBatch::new().put("c", "x")));
    let odd = hold(&fake, ANN, other).await;
    assert!(matches!(odd, Reply::Failed(_)), "{odd:?}");
}

#[tokio::test(start_paused = true)]
async fn who_waits_for_another_is_told_once_it_is_done() {
    let fake = Fake::new(Route::Here).watching();
    let wants = part(&fake, &[], &["b"]);
    assert_eq!(hold(&fake, ANN, Asked::Take(wants.clone())).await, stands());
    let began = Instant::now();
    let other = RequestId::hashed([1; 16]);
    let outlasts = || hold(&fake, BOB, Asked::Outlast(other));
    assert_eq!(outlasts().await, DONE);
    assert_eq!(began.elapsed(), Duration::from_secs(1), "it asks again");
    let lets_go = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        hold(&fake, ANN, Asked::Release).await
    };
    let (waited, released) = join(outlasts(), lets_go).await;
    assert_eq!((waited, released), (DONE, DONE));
    assert_eq!(began.elapsed(), Duration::from_millis(1_100));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_yields_lets_one_that_paid_pass() {
    let fake = Fake::new(Route::Here).watching();
    let wants = part(&fake, &[], &["b"]);
    let (ann, bob) = ((1, Footing::Paid), (2, Footing::Paid));
    assert_eq!(hold(&fake, ann, Asked::Take(wants.clone())).await, stands());
    let takes = || Asked::Take(wants.clone());
    assert_eq!(hold(&fake, bob, takes()).await, barred(1));
    assert_eq!(hold(&fake, ann, Asked::Yield).await, DONE);
    assert_eq!(
        hold(&fake, BOB, takes()).await,
        barred(1),
        "it paid nothing"
    );
    assert_eq!(hold(&fake, bob, takes()).await, stands());
}

#[tokio::test(start_paused = true)]
async fn what_is_renewed_is_held_for_longer() {
    let fake = Fake::new(Route::Here).watching();
    let takes = || Asked::Take(part(&fake, &[], &["b"]));
    assert_eq!(hold(&fake, ANN, takes()).await, stands());
    tokio::time::advance(Duration::from_secs(10)).await;
    assert_eq!(hold(&fake, ANN, Asked::Renew).await, stands());
    tokio::time::advance(Duration::from_secs(10)).await;
    assert_eq!(hold(&fake, BOB, takes()).await, barred(1));
    tokio::time::advance(Duration::from_secs(5)).await;
    assert_eq!(hold(&fake, BOB, takes()).await, stands());
}

#[tokio::test(start_paused = true)]
async fn only_a_leader_that_keeps_what_is_held_holds_anything() {
    let all = |fake: &Fake| {
        let wants = part(fake, &[], &["b"]);
        [
            Asked::Take(wants),
            Asked::Outlast(RequestId::hashed([3; 16])),
            Asked::Renew,
            Asked::Yield,
            Asked::Release,
        ]
    };
    let follower = Fake::new(Route::Unknown).watching();
    for asked in all(&follower) {
        let told = hold(&follower, ANN, asked).await;
        assert!(matches!(told, Reply::NotLeader { .. }), "{told:?}");
    }
    let plain = Fake::new(Route::Here);
    for asked in all(&plain) {
        let told = hold(&plain, ANN, asked).await;
        assert!(matches!(told, Reply::Failed(_)), "{told:?}");
    }
    let writes = Asked::Write(prepares(1, part(&plain, &[], &["b"])));
    let wrote = hold(&plain, ANN, writes).await;
    assert!(
        matches!(wrote, Reply::Applied(Outcome::Prepared { .. })),
        "{wrote:?}"
    );
}
