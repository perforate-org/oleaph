//! Calls of an app that some people get another version of.

use oleaph_cohort::{Cohort, Person};
use oleaph_crypto::Principal;
use oleaph_levels::Level;

use super::apps::{in_shop, install, listing, of_shop, prepare, shop, version};
use super::{apply, called, interpreting};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::call::Caller;
use crate::command::install::Candidate;
use crate::command::outcall::message::Message;
use crate::command::outcall::{Outcall, OutcallId, Outcalled, Recipient, Sent};
use crate::command::txn::WriteBatch;
use crate::group;
use crate::outcome::Outcome;
use crate::state::KvState;
use crate::version::Version;
use crate::{Edition, Editions, Incoming, Method, Others, Shown};

/// Has `share` of the people get the version of `body` of `shop`, which runs
/// that of `live`, once the shard has both.
fn widen(state: &mut KvState, version: u64, bodies: (&str, &str), share: &str) {
    let (live, body) = bodies;
    let mut editions = Editions::new(Digest::component(live.as_bytes()));
    let digest = Digest::component(body.as_bytes());
    assert!(editions.begin(Candidate::new(
        digest,
        Cohort::new(1, share.parse().unwrap())
    )));
    let versions = listing(1, editions);
    assert_eq!(
        install(state, version, versions),
        Outcome::Committed(Version::new(version))
    );
}

#[test]
fn a_person_gets_one_version_wherever_their_calls_come_from() {
    interpreting();
    let mut state = KvState::default();
    let _old = install(&mut state, 1, version("set n old"));
    let _new = install(&mut state, 2, version("set n new"));
    widen(&mut state, 3, ("set n old", "set n new"), "50%");
    let mut at = 3;
    let mut wrote = |call: Call| {
        at += 1;
        assert_eq!(apply(&mut state, at, call), called(at, ""));
        state.get(&in_shop(b"n")).unwrap().unwrap().into_owned()
    };
    let mut news = 0;
    for name in 0_u8..40 {
        let person = Some(Person::named(&[name]));
        let first = wrote(of_shop().of_person(person));
        assert_eq!(wrote(of_shop().of_person(person)), first);
        assert_eq!(wrote(of_shop().of_person(person).by(Caller::Shard)), first);
        news += u8::from(first == *b"new");
    }
    assert!((8..32).contains(&news), "about half: {news} of 40");
}

#[test]
fn a_part_either_version_wrote_across_shards_prepares() {
    interpreting();
    let mut state = KvState::default();
    let _old = install(&mut state, 1, version("set n v"));
    let _new = install(&mut state, 2, version("set n w"));
    widen(&mut state, 3, ("set n v", "set n w"), "5%");
    let own = |name: &[u8]| WriteBatch::new().put(in_shop(name), b"x".to_vec());
    for (at, name, body) in [(4, b"a", "set n v"), (5, b"b", "set n w")] {
        let digest = Digest::component(body.as_bytes());
        let prepared = prepare(&mut state, at, own(name), Some(digest));
        assert!(matches!(prepared, Outcome::Prepared { .. }), "{body}");
    }
}

#[test]
fn what_a_call_asks_for_is_of_the_same_person() {
    let person = Person::named(b"someone");
    let asked = || {
        let later = Recipient::Later(Deadline::from_millis(1));
        Sent::new(shop(), Outcall::to(later, b"h"))
    };
    let timer = asked().of_person(person);
    let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
    assert_eq!(Call::answering(&fired, &timer).person(), person);
    let by_keys = asked().of_person(of_shop().person());
    assert_eq!(
        Call::answering(&fired, &by_keys).person(),
        of_shop().person(),
        "of the keys of the call that asked"
    );
    let message = Message::new(shop(), b"p", Vec::new(), Vec::new());
    let sent = Sent::new(shop(), Outcall::to(Recipient::App(message), b"h"))
        .of_person(person)
        .stamped((b"home", (Version::new(1), 0), Deadline::ZERO), |to| {
            panic!("no mail to {to}")
        });
    assert_eq!(Call::delivered(&sent).unwrap().person(), person);
}

#[test]
fn a_call_says_whom_it_is_of_and_round_trips() {
    let signer = Principal::from_bytes(&[7; 29]).unwrap();
    let person = Person::named(b"someone");
    assert_eq!(of_shop().of_person(Some(person)).person(), person);
    assert_eq!(
        of_shop().by(Caller::Principal(signer)).person(),
        Person::named(signer.as_bytes()),
        "the principal's"
    );
    let elsewhere = Call::app(shop(), b"p".to_vec(), vec![group::key(b"m", b"")], vec![]);
    assert_eq!(of_shop().person(), of_shop().by(Caller::Shard).person());
    assert_ne!(of_shop().person(), elsewhere.person(), "of other keys");
    let call = of_shop().of_person(Some(person));
    let encoded = Command::Call(call.clone()).encode().unwrap();
    assert_eq!(
        Command::decode(Level::FIRST, encoded.payload()).unwrap(),
        Command::Call(call)
    );
    assert_eq!(of_shop().of_person(Some(person)).of_person(None), of_shop());
    let by_digest = Call::new(Digest::component(b"x"), Vec::new(), Vec::new());
    assert_eq!(by_digest.clone().of_person(Some(person)), by_digest);
}

#[test]
fn whom_either_version_fails_is_told_once() {
    interpreting();
    let mut state = KvState::default();
    let _old = install(&mut state, 1, version("fail"));
    let _new = install(&mut state, 2, version("echo"));
    let incoming = Incoming::new(Method::Get, "/", Vec::new(), Vec::new());
    let asked = |name: u8| {
        let call = Call::web(shop(), &incoming).unwrap();
        call.of_person(Some(Person::named(&[name])))
    };
    let _before = apply(&mut state, 3, asked(0));
    assert_eq!(
        state.told((None, &shop())).failing(),
        None,
        "there is one version"
    );
    widen(&mut state, 4, ("fail", "echo"), "50%");
    let mut at = 4;
    for name in (0..20).chain(0..20) {
        at += 1;
        let _answered = apply(&mut state, at, asked(name));
    }
    let tried = Shown::beside(shop(), Edition::of(Digest::component(b"fail")));
    let _tried = apply(&mut state, 50, Call::web(tried, &incoming).unwrap());

    let told = state.told((None, &shop()));
    let failing = told.failing().unwrap();
    assert_eq!(failing.turn(), 1);
    let counts: Vec<_> = failing.counts().into_values().collect();
    let [(0, old)] = counts.as_slice() else {
        panic!("only the old one fails: {counts:?}");
    };
    assert!((4..16).contains(old), "about half of 20: {old}");
    assert_eq!(told.others(), Others::AsBefore, "who knows");
    let turn = failing.turn();
    assert_eq!(told.of_turn(turn), Some((failing, Others::AsBefore)));
    assert_eq!(told.of_turn(turn + 1), None, "that failed nobody yet");
}

#[test]
fn a_version_that_fails_only_since_another_set_out_is_told() {
    interpreting();
    let incoming = Incoming::new(Method::Get, "/", Vec::new(), Vec::new());
    for (before, tried, others) in [
        ("echo", "fail", Others::Worse),
        ("fail", "echo", Others::AsBefore),
    ] {
        let mut state = KvState::default();
        let _tried = install(&mut state, 1, version(tried));
        let _live = install(&mut state, 2, version(before));
        let mut at = 2;
        let mut answers = |shard: &mut KvState, call: Call| {
            at += 1;
            let _answered = apply(shard, at, call);
        };
        let beside = Shown::beside(shop(), Edition::of(Digest::component(tried.as_bytes())));
        for _ in 0..100 {
            answers(&mut state, Call::web(shop(), &incoming).unwrap());
            answers(&mut state, Call::web(beside.clone(), &incoming).unwrap());
        }
        widen(&mut state, 500, ("fail", "echo"), "50%");
        for name in 0_u8..40 {
            let call = Call::web(shop(), &incoming).unwrap();
            let call = call.of_person(Some(Person::named(&[name])));
            let _answered = apply(&mut state, 501 + u64::from(name), call);
        }
        assert_eq!(
            state.told((None, &shop())).others(),
            others,
            "{before} before"
        );
    }
}
