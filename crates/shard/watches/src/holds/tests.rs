//! What is held for a call, and who waits for it.

use std::sync::Arc;
use std::time::Duration;

use oleaph_logs::RequestId;
use oleaph_storage::Touches;
use tokio::time::{Instant, advance};

use super::{Claim, Footing, Holds, LASTS, Patience};

const ANN: RequestId = RequestId::hashed([1; 16]);
const BOB: RequestId = RequestId::hashed([2; 16]);
const CAT: RequestId = RequestId::hashed([3; 16]);

fn touches(reads: &[&str], writes: &[&str]) -> Touches {
    let keys = |keys: &[&str]| {
        let keys = keys.iter().map(|key| key.as_bytes().to_vec());
        keys.collect::<Vec<_>>()
    };
    Touches::new(keys(reads), keys(writes))
}

/// Holds `of` for `call`, where no write is on its way.
async fn held(holds: &Holds, call: RequestId, of: &Touches) {
    let Claim::Settling(flying) = holds.hold(call, of) else {
        panic!("it is held already, or by another");
    };
    assert!(holds.settle(call, &flying, late()).await);
    assert_eq!(holds.hold(call, of), Claim::Settled);
}

/// A moment that is long after those of these tests.
fn late() -> Patience {
    Patience::of(Duration::from_secs(3600))
}

#[tokio::test(start_paused = true)]
async fn one_who_wants_what_another_holds_waits_until_it_is_done() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&["seat"], &["seat"]);
    held(&holds, ANN, &seat).await;
    assert_eq!(holds.hold(BOB, &seat), Claim::InTheWay);
    assert!(holds.fly(BOB, &seat).is_none());
    assert!(holds.fly_unheld().is_none());
    assert!(holds.fly(BOB, &touches(&["seat 2"], &["seat 2"])).is_some());
    let waiting = {
        let (holds, seat) = (Arc::clone(&holds), seat.clone());
        tokio::spawn(async move { holds.clear(BOB, &seat, late()).await })
    };
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    let began = Instant::now();
    drop(holds.fly(ANN, &seat).unwrap());
    holds.release(ANN);
    waiting.await.unwrap();
    assert_eq!(Instant::now(), began, "it waited no longer");
    held(&holds, BOB, &seat).await;
}

#[tokio::test(start_paused = true)]
async fn what_is_read_is_shared_and_what_is_written_is_not() {
    let holds = Arc::new(Holds::default());
    held(&holds, ANN, &touches(&["price"], &["seat"])).await;
    let others = [
        (touches(&["price"], &["seat 2"]), true),
        (touches(&[], &["price"]), false),
        (touches(&["seat"], &["page"]), false),
        (touches(&[], &["seat"]), false),
    ];
    for (other, goes) in others {
        assert_eq!(holds.fly(BOB, &other).is_some(), goes, "{other:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn what_is_held_is_settled_once_what_was_on_its_way_applied() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&["seat"], &["seat"]);
    let flight = holds.fly_unheld().unwrap();
    let Claim::Settling(flying) = holds.hold(ANN, &seat) else {
        panic!("it is held already");
    };
    let again = holds.hold(ANN, &seat);
    assert!(matches!(again, Claim::Settling(_)), "not settled yet");
    let settling = {
        let holds = Arc::clone(&holds);
        tokio::spawn(async move { holds.settle(ANN, &flying, late()).await })
    };
    tokio::task::yield_now().await;
    assert!(!settling.is_finished());
    drop(flight);
    assert!(settling.await.unwrap());
    assert_eq!(holds.hold(ANN, &seat), Claim::Settled);
    let more = touches(&["seat", "price"], &["seat"]);
    assert!(matches!(holds.hold(ANN, &more), Claim::Settling(_)));
    assert_eq!(holds.held(ANN), Some(more));
}

#[tokio::test(start_paused = true)]
async fn two_that_hold_and_want_the_others_do_not_wait_for_each_other() {
    let holds = Arc::new(Holds::default());
    let (left, right) = (
        touches(&["left"], &["left"]),
        touches(&["right"], &["right"]),
    );
    let both = touches(&["left", "right"], &["left", "right"]);
    held(&holds, ANN, &left).await;
    held(&holds, BOB, &right).await;
    assert_eq!(holds.hold(ANN, &both), Claim::InTheWay);
    assert!(matches!(holds.hold(BOB, &both), Claim::Settling(_)));
    holds.release(BOB);
    held(&holds, ANN, &both).await;
}

#[tokio::test(start_paused = true)]
async fn one_who_holds_something_writes_at_once() {
    let holds = Arc::new(Holds::default());
    held(&holds, ANN, &touches(&["seat"], &[])).await;
    held(&holds, BOB, &touches(&["seat"], &[])).await;
    assert!(holds.fly(ANN, &touches(&["seat"], &["seat"])).is_some());
}

#[tokio::test(start_paused = true)]
async fn a_hold_runs_out() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&["seat"], &["seat"]);
    held(&holds, ANN, &seat).await;
    let began = Instant::now();
    holds.clear(BOB, &seat, Patience::of(LASTS / 2)).await;
    assert_eq!(
        began.elapsed().as_secs(),
        (LASTS / 2).as_secs(),
        "no longer"
    );
    assert_eq!(holds.hold(ANN, &seat), Claim::Settled, "for longer now");
    let renewed = Instant::now();
    advance(LASTS / 2).await;
    holds.clear(BOB, &seat, late()).await;
    assert_eq!(renewed.elapsed().as_secs(), LASTS.as_secs());
    assert!(holds.fly_unheld().is_some());
}

#[tokio::test(start_paused = true)]
async fn nothing_is_held_once_another_leads() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&["seat"], &["seat"]);
    held(&holds, ANN, &seat).await;
    assert!(!holds.is_empty());
    let began = Instant::now();
    holds.lose();
    holds.clear(BOB, &seat, late()).await;
    assert_eq!(Instant::now(), began, "at once");
    assert!(holds.is_empty());
    assert_eq!(holds.held(ANN), None);
}

#[tokio::test(start_paused = true)]
async fn a_hold_lasts_longer_as_its_call_awaits_another_answer() {
    let holds = Arc::new(Holds::default());
    held(&holds, ANN, &touches(&["seat"], &["seat"])).await;
    advance(LASTS / 2).await;
    holds.renew(ANN);
    advance(LASTS / 2).await;
    assert!(!holds.is_empty());
    advance(LASTS / 2).await;
    assert!(holds.is_empty());
}

#[tokio::test(start_paused = true)]
async fn one_waits_for_all_who_hold_what_it_wants() {
    let holds = Arc::new(Holds::default());
    let price = touches(&["price"], &[]);
    held(&holds, ANN, &price).await;
    advance(LASTS / 2).await;
    held(&holds, CAT, &price).await;
    let second = Instant::now();
    holds.clear(BOB, &touches(&[], &["price"]), late()).await;
    assert_eq!(second.elapsed().as_secs(), LASTS.as_secs());
}

#[tokio::test(start_paused = true)]
async fn one_who_holds_something_goes_on_once_the_other_waits_itself() {
    let holds = Arc::new(Holds::default());
    let (left, right) = (touches(&[], &["left"]), touches(&[], &["right"]));
    let both = touches(&[], &["left", "right"]);
    held(&holds, ANN, &left).await;
    held(&holds, BOB, &right).await;
    let waiting = {
        let (holds, both) = (Arc::clone(&holds), both.clone());
        tokio::spawn(async move { holds.clear(BOB, &both, late()).await })
    };
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    let began = Instant::now();
    assert_eq!(holds.hold(ANN, &both), Claim::InTheWay);
    waiting.await.unwrap();
    assert_eq!(Instant::now(), began, "told at once");
}

#[tokio::test(start_paused = true)]
async fn a_call_takes_more_beside_what_it_holds() {
    let holds = Arc::new(Holds::default());
    let (seat, purse) = (touches(&[], &["seat"]), touches(&["purse"], &[]));
    for wants in [&seat, &purse] {
        let flying = holds.take((ANN, Footing::New), wants).unwrap();
        assert!(holds.settle(ANN, &flying, late()).await);
    }
    assert_eq!(holds.held(ANN), Some(touches(&["purse"], &["seat"])));
    assert_eq!(holds.take((BOB, Footing::New), &seat), Err(ANN));
    assert_eq!(
        holds.take((BOB, Footing::New), &touches(&[], &["purse"])),
        Err(ANN)
    );
    assert_eq!(holds.held(BOB), None, "one who is refused holds nothing");
    assert_eq!(
        holds.take((BOB, Footing::New), &purse),
        Ok([].into()),
        "two may read"
    );
}

#[tokio::test(start_paused = true)]
async fn what_a_call_takes_settles_as_the_writes_on_their_way_land() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&[], &["seat"]);
    let flight = holds.launch((BOB, Footing::New), &seat).unwrap();
    let flying = holds.take((ANN, Footing::New), &seat).unwrap();
    let soon = Patience::of(Duration::from_secs(1));
    assert!(!holds.settle(ANN, &flying, soon).await);
    drop(flight);
    assert!(holds.settle(ANN, &flying, soon).await);
}

#[tokio::test(start_paused = true)]
async fn only_one_that_paid_passes_one_that_yields() {
    let holds = Arc::new(Holds::default());
    let seat = touches(&[], &["seat"]);
    let (paid, new) = ((CAT, Footing::Paid), (CAT, Footing::New));
    assert_eq!(holds.take((BOB, Footing::Paid), &seat), Ok([].into()));
    assert_eq!(holds.take(paid, &seat), Err(BOB));
    assert_eq!(holds.launch(new, &seat).err(), Some(BOB));
    assert!(
        holds.launch(paid, &seat).is_ok(),
        "one that paid does not wait to write"
    );
    holds.yields(BOB);
    assert_eq!(holds.take(new, &seat), Err(BOB));
    assert_eq!(holds.launch(new, &seat).err(), Some(BOB));
    assert_eq!(holds.take(paid, &seat), Ok([].into()));
    // It takes its keys again once it need not wait, and yields no longer.
    holds.release(CAT);
    assert_eq!(holds.take((BOB, Footing::Paid), &seat), Ok([].into()));
    assert_eq!(holds.take(paid, &seat), Err(BOB));
}

#[tokio::test(start_paused = true)]
async fn the_first_of_those_in_the_way_is_told() {
    let holds = Arc::new(Holds::default());
    let (seat, purse) = (touches(&[], &["seat"]), touches(&[], &["purse"]));
    for (call, wants) in [(BOB, seat), (ANN, purse)] {
        assert_eq!(holds.take((call, Footing::New), &wants), Ok([].into()));
    }
    let both = touches(&[], &["purse", "seat"]);
    assert_eq!(holds.take((CAT, Footing::New), &both), Err(ANN));
}

#[tokio::test(start_paused = true)]
async fn one_outlasts_another_that_is_done_yields_or_runs_out() {
    let seat = touches(&[], &["seat"]);
    let ends: [fn(&Holds); 2] = [|holds| holds.release(ANN), |holds| holds.yields(ANN)];
    for (footing, end, lasts) in [
        (Footing::New, ends[0], Duration::ZERO),
        (Footing::Paid, ends[1], Duration::ZERO),
        (Footing::New, ends[1], LASTS),
    ] {
        let holds = Arc::new(Holds::default());
        let _flying = holds.take((ANN, Footing::Paid), &seat).unwrap();
        let began = Instant::now();
        let waiting = tokio::spawn(outlasted(Arc::clone(&holds), footing));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        end(&holds);
        waiting.await.unwrap();
        assert_eq!(Instant::now().duration_since(began), lasts);
    }
    let holds = Holds::default();
    holds.outlast(Footing::New, ANN, late()).await;
}

/// Waits, as a call of this `footing`, for what is held for Ann.
async fn outlasted(holds: Arc<Holds>, footing: Footing) {
    holds.outlast(footing, ANN, late()).await;
}

#[test]
fn no_two_strangers_are_the_same() {
    let holds = Arc::new(Holds::default());
    let first = holds.stranger();
    assert_ne!(first, holds.stranger());
    let _flight = holds.fly_unheld();
    assert_ne!(first, holds.stranger());
}
