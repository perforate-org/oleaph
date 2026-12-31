//! Tests of the mails that the apps of an area send daemons.

use std::time::Duration;

use oleaph_crypto::Principal;

use super::super::super::area::Installed;
use super::apps::{command, install, shop, version};
use super::interpreting;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::call::Call;
use crate::command::install::{DaemonName, Install};
use crate::command::kept::area::mails::Posting;
use crate::command::kept::area::timers::Timer;
use crate::command::outcall::mail::Mailed;
use crate::command::outcall::{OutcallId, Outcalled, Response, Unanswered};
use crate::command::txn::WriteBatch;
use crate::outcome::Outcome;
use crate::span::{End, Prefix, Span};
use crate::state::KvState;
use crate::version::Version;

/// How long a mail that says nothing else waits, with the hour after.
const GIVEN_UP: Duration = Duration::from_secs(4 * 24 * 60 * 60 + 60 * 60);

fn area() -> Prefix {
    Prefix::new("a/")
}

fn bot() -> DaemonName {
    "bot".parse().unwrap()
}

/// `install` in the area, as a command of the shard.
fn within(install: Install) -> Install {
    let Some(Command::Install(install)) = Command::Install(install).under(&area()) else {
        panic!("a change to the apps of an area");
    };
    install
}

/// The daemons that `named` says, each signing as the bytes of its name.
fn lets_in(named: &[&str]) -> Install {
    let each = named.iter().map(|name| {
        let signs = Principal::from_bytes(name.as_bytes()).unwrap();
        format!("{name}={signs}")
    });
    let each: Vec<_> = each.collect();
    within(Install::Daemons(each.join(" ").parse().unwrap()))
}

/// Has the shop, whose body is `mail x`, ask `bot` at `now`.
fn ask(state: &mut KvState, at: u64, now: Deadline) -> Outcome {
    let call = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    let call = Command::Call(call).under(&area()).unwrap();
    state.apply_at(Version::new(at), now, call).unwrap()
}

/// A shard with a shop in the area that asks `bot`, which it lets in.
fn having() -> KvState {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, within(version("mail x")));
    let _let_in = install(&mut state, 2, lets_in(&["bot"]));
    state
}

/// The mails to `bot` that `state` keeps, each under its key.
fn posted(state: &KvState) -> Vec<(Vec<u8>, Posting)> {
    let span = area().span(&Posting::span(&bot(), None).unwrap()).unwrap();
    let held = state.range(std::ops::Bound::Included(span.start()), span.end().bound());
    let read = held.map(|entry| {
        let (key, value) = entry.unwrap();
        (key.into_owned(), Posting::read(&value).unwrap())
    });
    read.collect()
}

fn timers(state: &KvState) -> Vec<Timer> {
    state.timers(&area(), 99).unwrap()
}

/// What the handler is given that `timer` calls at its moment.
fn told(timer: Timer) -> Vec<Vec<u8>> {
    let due = timer.due();
    let Some((Command::Call(call), None)) = timer.into_command(due) else {
        panic!("a call of a handler");
    };
    assert_eq!(call.place(), Some(&area()));
    assert_eq!(call.procedure_name(), Some(b"rang".as_slice()));
    call.args().to_vec()
}

/// What a handler is given that is told `outcalled`.
fn given(outcalled: &Outcalled) -> Vec<Vec<u8>> {
    use crate::command::outcall::{Outcall, Recipient, Sent};
    let sent = Outcall::to(Recipient::Later(Deadline::ZERO), b"rang");
    let call = Call::handed(outcalled, &Sent::new(shop(), sent));
    call.args().to_vec()
}

#[test]
fn a_mail_of_an_area_is_a_key_and_a_timer_of_it_until_it_is_answered() {
    let mut state = having();
    let now = Deadline::from_millis(5);
    assert!(matches!(ask(&mut state, 3, now), Outcome::Called { .. }));
    assert_eq!(state.outbox().count(), 0, "the shard keeps none itself");
    let (key, posting) = posted(&state).remove(0);
    let id = OutcallId::new(Version::new(3), 0);
    let [timer] = &timers(&state)[..] else {
        panic!("one timer");
    };
    assert_eq!(timer.due(), now.after(GIVEN_UP));
    let unknown = Outcalled::new(id, Err(Unanswered::Unknown));
    assert_eq!(told(timer.clone()), given(&unknown));
    let asks = |at: &[u8]| {
        let value = state.get(at).unwrap().unwrap();
        value.windows(6).any(|part| part == b"/asked")
    };
    assert_eq!([&key, timer.key()].map(asks), [true, false], "once");
    let gone = WriteBatch::new().delete(timer.key().to_vec());
    assert_eq!(timer.gone(), gone.delete(key.clone()), "both");
    for held in [key, area().key(b"app.mailed/bot")] {
        assert!(state.get(&held).unwrap().is_some());
        let taken = Command::Kv(WriteBatch::new().delete(held));
        assert_eq!(state.lets(&area(), &taken), Ok(false), "no writer does");
    }

    let later = now.after(Duration::from_secs(1));
    let response = || Response::new(200, Vec::new(), b"x".to_vec());
    let mailed = Mailed::new(posting.mail(), Vec::new(), Ok(response()));
    let homed = Mailed::new(posting.mail(), b"app/shop/".to_vec(), Ok(response()));
    let Some(Command::Mailed(homed)) = Command::Mailed(homed).under(&area()) else {
        panic!("an answer to an app of the area");
    };
    assert_eq!(homed.home(), b"a/app/shop/");
    let answered = |held: &KvState, area: &Prefix, daemon: &str| {
        let daemon = daemon.parse().unwrap();
        let told = held.mailed_within((area, &daemon), mailed.clone(), later);
        told.unwrap().unwrap()
    };
    assert_eq!(answered(&state, &area(), "other"), None);
    assert_eq!(answered(&state, &Prefix::new("b/"), "bot"), None);
    let batch = answered(&state, &area(), "bot").unwrap();
    let _put = command(&mut state, 4, Command::Kv(batch));
    assert!(posted(&state).is_empty());
    let [tells] = &timers(&state)[..] else {
        panic!("one timer");
    };
    assert_eq!(tells.due(), later, "at once");
    assert_eq!(
        told(tells.clone()),
        given(&Outcalled::new(id, Ok(response())))
    );
    assert_eq!(answered(&state, &area(), "bot"), None, "awaited no more");
}

#[test]
fn the_mails_of_an_area_to_a_daemon_are_numbered_in_turn() {
    let mut state = having();
    for at in 3..6 {
        let _asked = ask(&mut state, at, Deadline::from_millis(at));
    }
    let ids: Vec<_> = posted(&state).iter().map(|(_, one)| one.mail()).collect();
    let numbers: Vec<_> = ids.iter().map(|id| id.number()).collect();
    assert_eq!(numbers, [1, 2, 3], "in the order of their keys");
    assert!(ids.iter().all(|id| id.line() == ids[0].line()));
    let past = Posting::span(&bot(), Some(ids[1])).unwrap();
    let held = |id: usize| past.contains(area().strip(&posted(&state)[id].0).unwrap());
    assert_eq!([0, 1, 2].map(held), [false, false, true]);
}

#[test]
fn a_mail_to_a_daemon_that_an_area_lets_in_no_more_is_given_up_at_once() {
    let mut state = having();
    let mut asks = |at, now| drop(ask(&mut state, at, Deadline::from_millis(now)));
    asks(3, 5);
    asks(4, 5);
    let _more = install(&mut state, 5, lets_in(&["bot", "other"]));
    let is_late = |held: &KvState| {
        let day = Deadline::from_millis(5).after(Duration::from_secs(24 * 60 * 60));
        timers(held).iter().all(|timer| timer.due() > day)
    };
    assert!(is_late(&state), "it is in still");
    let _out = install(&mut state, 6, lets_in(&["other"]));
    let due: Vec<_> = timers(&state).iter().map(Timer::due).collect();
    let next = Deadline::from_millis(5).next();
    assert_eq!(due, [next, next]);
    let unknown = Outcalled::new(OutcallId::new(Version::new(3), 0), Err(Unanswered::Unknown));
    assert_eq!(told(timers(&state).remove(0)), given(&unknown));

    let _refused = ask(&mut state, 7, Deadline::from_millis(9));
    assert_eq!(posted(&state).len(), 2, "it is asked no more");
    let refused = Outcalled::new(OutcallId::new(Version::new(7), 0), Err(Unanswered::Refused));
    let last = timers(&state).pop().unwrap();
    assert_eq!(last.due(), Deadline::from_millis(9));
    assert_eq!(told(last), given(&refused));
}

#[test]
fn a_span_is_of_the_mails_to_one_daemon_or_of_none() {
    let all = Posting::span(&bot(), None).unwrap();
    assert_eq!(Posting::reader(&all), Some(bot()));
    let last = Span::new(all.start(), End::Before(b"app.mails/bot\x001".to_vec()));
    assert_eq!(Posting::reader(&last.unwrap()), Some(bot()));
    let longer = Posting::span(&"bot-2".parse().unwrap(), None).unwrap();
    assert!(!all.overlaps(&longer));
    for (first, end) in [
        ("app.mails/", End::Before(b"app.mails/z".to_vec())),
        ("app.mails/bot", all.end().clone()),
        (
            "app.mails/bot\0",
            End::Before(b"app.mails/bot\x01a".to_vec()),
        ),
        ("app.mails/bot\0", End::Unbounded),
        (
            "app.mailed/bot\0",
            End::Before(b"app.mailed/bot\x001".to_vec()),
        ),
    ] {
        let span = Span::new(first, end).unwrap();
        assert_eq!(Posting::reader(&span), None, "{span:?}");
    }
    assert_eq!(Posting::read(b"garbled"), None);
    assert_ne!(Installed::key(&area()), all.start());
}
