//! Calls across shards that are given random values.

use std::collections::BTreeSet;

use oleaph_storage::{
    Answers, Asking, Chance, Method, OutcallId, Outcalled, Pledge, Random, Request, Response,
    Version,
};

use super::{
    Abort, Applied, Call, Command, Deadline, Due, Handler, Handlers, Ledger, Order, Outcome,
    Parted, Settled, ShardState, Turn, brought, commits, empty, handler, handlers, parts, prepares,
    seated, standing, tells,
};
use crate::fixture::{Tick, vouchers};
use crate::replica::rules::fixture::{
    controlling, proving, shop, side, sided, signed_for, with_value,
};
use crate::replica::rules::grounds::Ungrounded;
use crate::view::Time;

use super::HALF;

/// Both shards, the committee of the first of which dealt.
fn sides() -> [Ledger; 2] {
    let [here, there] = [1, 2].map(|id| sided(HALF, id, proving()));
    [here.dealt(&vouchers()), there]
}

/// The call that burns `fuel` and writes on both shards, told apart.
fn hears(fuel: &str) -> Call {
    let prefixes = vec![b"count".to_vec(), b"said".to_vec()];
    Call::app(shop(), b"hear".to_vec(), prefixes, vec![fuel.into()]).told_apart([1; 16])
}

/// What becomes of `call` as it asks for a value at a height of `ledger` whose
/// own is all `picks`.
fn asks(ledger: &mut Ledger, call: &Call, (picks, nonce): (u8, u8)) -> Settled {
    let asks = Command::Call(call.clone().drawing(Some(Random::Wanted)));
    let order = Order::Command(signed_for(&side(HALF, 1), &asks, nonce)).encode();
    let view = ledger.height().get().checked_add(1).unwrap();
    let settled = with_value(ledger, &Tick::at(Time::new(view), vec![order]), picks);
    assert_eq!(ledger.attested(), ledger.afresh());
    settled.into_iter().next().unwrap()
}

fn pledged(settled: &Settled) -> Pledge {
    let Settled::Applied(Applied::Data(Outcome::Pledged { pledge, .. })) = settled else {
        panic!("{settled:?}");
    };
    *pledge
}

/// As [`asks`], of one that is given a value.
fn is_given(ledger: &mut Ledger, call: &Call, by: (u8, u8)) -> Pledge {
    pledged(&asks(ledger, call, by))
}

fn aborted(why: Abort) -> Settled {
    Settled::Applied(Applied::Data(Outcome::Aborted(why)))
}

//= docs/apps.md#draw-random-values
//# Whoever asked sees the value then, but cannot get another for the call, or stop
//# it: if they do not go on, the members of that shard run it.
#[test]
fn a_call_runs_with_the_value_it_was_given_and_no_other() {
    let [mut here, mut there] = sides();
    let call = hears("5");
    let pledge = is_given(&mut here, &call, (9, 2));
    assert_ne!(pledge.value(), [9; 32], "the height's is for all its calls");
    let given = call.clone().pledged(&pledge);

    // Nobody's word is enough for another value, here or there.
    let chosen = given.clone().drawing(Some(Random::Given([7; 32])));
    let refused = tells(&mut here, 1, &parts(&chosen, 0)[0], &[], 3);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");
    let [first, second] = parts(&given, 0);
    let unheard = Settled::Ungrounded(Ungrounded::Unheard);
    assert_eq!(tells(&mut there, 2, &second, &[], 3), unheard);

    // Who asked needs not run it: the shard owes it to the members.
    let owed = handler(&here);
    let id = given.delivery().unwrap().id();
    assert_eq!((owed.due(), &owed.into_call()), (Due::Message(id), &given));
    prepares(&mut here, (1, &first), &[], 4);
    let shown = [standing(&here, 1)];
    prepares(&mut there, (2, &second), &shown, 4);
    commits([&mut here, &mut there], 1, 5);
    empty(&mut here, Deadline::from_millis(1));
    assert_eq!(handlers(&here), [], "it ran");
}

/// Who knows the value is told what the call came to, and nobody else.
#[test]
fn a_call_that_ran_tells_what_it_came_to() {
    let [mut here, mut there] = sides();
    let given = hears("5").pledged(&is_given(&mut here, &hears("5"), (9, 2)));
    let [first, second] = parts(&given, 0);
    prepares(&mut here, (1, &first), &[], 3);
    let shown = [standing(&here, 1)];
    prepares(&mut there, (2, &second), &shown, 3);
    commits([&mut here, &mut there], 1, 4);

    let again = Command::Call(given.clone());
    let told = tells(&mut here, 1, &again, &[], 5);
    let replied = matches!(
        told,
        Settled::Applied(Applied::Data(Outcome::Called { .. }))
    );
    assert!(replied, "{told:?}");
    let guessed = given.drawing(Some(Random::Given([7; 32])));
    let refused = tells(&mut here, 1, &Command::Call(guessed), &[], 6);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");
}

/// The shard gives a message's handler the value, and takes the call with no
/// other, nor with none, from then on.
#[test]
fn what_a_shard_has_run_itself_is_given_one_value() {
    let ([here, _], id, _) = brought("shop 5 count said");
    let mut here = here.dealt(&vouchers());
    let call = handler(&here).into_call();
    let pledge = is_given(&mut here, &call, (9, 2));
    assert_eq!(pledge.until(), None, "the message tells it");
    assert_eq!(is_given(&mut here, &call, (8, 3)), pledge, "the same again");

    let owed = handler(&here);
    assert_eq!(owed.due(), Due::Message(id));
    let given = owed.into_call();
    assert_eq!(given, call.clone().pledged(&pledge));
    let refused = tells(&mut here, 1, &parts(&call, 0)[0], &[], 4);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");
    prepares(&mut here, (1, &parts(&given, 0)[0]), &[], 5);
    assert_eq!(
        given.chance_of(Chance::Missing),
        Chance::Given(pledge.value())
    );
}

/// Another part of the call, with no value, may commit yet.
#[test]
fn a_call_whose_part_is_prepared_is_given_no_value() {
    let ([here, _], _, _) = brought("shop 5 count said");
    let mut here = here.dealt(&vouchers());
    let call = handler(&here).into_call();
    prepares(&mut here, (1, &parts(&call, 0)[0]), &[], 2);
    let settled = asks(&mut here, &call, (9, 3));
    let held = matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Held { .. })))
    );
    assert!(held, "{settled:?}");
}

#[test]
fn a_height_without_a_value_and_a_shard_without_the_first_key_give_none() {
    let [mut here, mut there] = sides();
    let wanted = Command::Call(hears("5").drawing(Some(Random::Wanted)));
    assert_eq!(
        tells(&mut here, 1, &wanted, &[], 2),
        aborted(Abort::Undrawn)
    );
    assert_eq!(here.take_undrawn().len(), 1, "for the next to ask");
    assert_eq!(
        tells(&mut there, 2, &wanted, &[], 2),
        aborted(Abort::Ungraphed)
    );
    let gone = Call::app(
        "cart".parse().unwrap(),
        b"hear".to_vec(),
        vec![b"c".to_vec()],
        vec![],
    );
    let gone = gone.within(oleaph_storage::Prefix::new("app/"));
    let settled = asks(&mut here, &gone, (9, 3));
    assert!(!matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Pledged { .. }))
    ));
    assert_eq!(handlers(&here), []);
}

#[test]
fn whoever_asked_goes_before_the_members_who_go_one_after_another() {
    let [mut here, _] = sides();
    let _pledge = is_given(&mut here, &hears("5"), (9, 2));
    let turn = |node| {
        let handlers = seated(node, |sitting| here.handlers(sitting));
        handlers.first().map(Handler::turn).unwrap()
    };
    let turns: BTreeSet<String> = (1..=4).map(|node| format!("{:?}", turn(node))).collect();
    let after = (2..=5).map(|place| format!("{:?}", Turn::alone(place)));
    assert_eq!(turns, after.collect());
}

#[test]
fn a_call_that_did_not_run_in_time_is_owed_no_more() {
    let [mut here, _] = sides();
    let pledge = is_given(&mut here, &hears("5"), (9, 2));
    let until = pledge.until().unwrap();
    empty(&mut here, until);
    assert_eq!(handlers(&here).len(), 1, "until just then");
    empty(&mut here, until.next());
    empty(&mut here, until.next());
    assert_eq!(handlers(&here), []);
}

#[test]
fn a_ledger_resumes_splits_and_joins_with_the_calls_it_gave_values() {
    let [mut here, _] = sides();
    assert!(is_given(&mut here, &hears("5"), (9, 2)).until().is_some());
    let resumed = Ledger::new(ShardState::default())
        .resume(here.encoded().stored(here.height()))
        .unwrap();
    assert_eq!(resumed.attested(), here.attested());
    assert_eq!(handlers(&resumed), handlers(&here));
    let parted = Parted::new(here.state().clone(), controlling(proving()));
    let born = Ledger::born(parted.with(here.apps().split_off())).unwrap();
    assert_eq!(handlers(&born), handlers(&here));

    let mut joined = Handlers::new();
    joined.join(&here.apps().split_off().handlers);
    let due = handler(&here).due();
    assert!(joined.until(due).is_some());
    joined.clear_but((&side(HALF, 2), here.kv()), Deadline::ZERO);
    assert!(joined.until(due).is_none(), "its first key is elsewhere");
    // A handler that was given one has it in the other half too.
    let ([other, _], _, _) = brought("shop 5 count said");
    let mut other = other.dealt(&vouchers());
    let call = handler(&other).into_call();
    assert!(is_given(&mut other, &call, (9, 2)).until().is_none());
    let other_resumed = Ledger::new(ShardState::default())
        .resume(other.encoded().stored(other.height()))
        .unwrap();
    assert_eq!(handlers(&other_resumed), handlers(&other));
}

/// The call numbered `number`, with `args`.
fn numbered(number: u128, args: Vec<u8>) -> Call {
    let prefixes = vec![b"count".to_vec()];
    let call = Call::app(shop(), b"hear".to_vec(), prefixes, vec![args]);
    call.told_apart(number.to_le_bytes())
}

/// What `handlers` gives `call`: how many bytes it takes.
fn weighs(handlers: &mut Handlers, call: Call) -> Result<usize, Abort> {
    let pledged = handlers.pledge(call, (Some([9; 32]), Deadline::ZERO));
    pledged.map(|(_, weight)| weight)
}

#[test]
fn a_shard_owes_only_so_many_calls_it_gave_values() {
    let mut handlers = Handlers::new();
    let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
    handlers.owe(fired, Deadline::ZERO);
    for number in 0..super::super::MOST_PLEDGED {
        let call = numbered(u128::try_from(number).unwrap(), Vec::new());
        assert!(weighs(&mut handlers, call).unwrap() > 0, "{number}");
    }
    let more = weighs(&mut handlers, numbered(5_000, Vec::new()));
    assert_eq!(more, Err(Abort::Crowded));
}

#[test]
fn a_shard_keeps_only_so_many_bytes_of_calls_it_gave_values() {
    let most = super::super::MOST_PLEDGED_BYTES;
    let half = vec![0; most.div_ceil(2)];
    let mut few = Handlers::new();
    let first = weighs(&mut few, numbered(1, half.clone())).unwrap();
    assert!(first > half.len());
    let room = most - first;
    let beside = first - half.len();
    let fits = vec![0; room - beside];
    let more = weighs(&mut few, numbered(2, [&fits[..], &[0]].concat()));
    assert_eq!(more, Err(Abort::Crowded));
    assert_eq!(
        weighs(&mut few, numbered(3, fits)),
        Ok(room),
        "just so many"
    );
}

/// `call` as it was answered with so many `bytes`.
fn answered(call: Call, bytes: usize) -> Call {
    let mut asking = Asking::new(None);
    let request = Request::new(Method::Post, "https://example.com/", 100);
    assert!(asking.ask(request).unwrap().is_none());
    let wanted = asking.wanted().unwrap();
    let mut answers = Answers::default().after(&wanted).unwrap();
    let came = || Ok(Response::new(200, Vec::new(), vec![0; bytes]));
    let wants = wanted.requests();
    answers.extend(wants.map(|(want, _, _)| (want, Deadline::ZERO, came())));
    call.hearing(answers)
}

#[test]
fn a_shard_hears_of_a_call_only_while_it_may_owe_it() {
    let mut handlers = Handlers::new();
    let given = |number: u8| {
        let pledge = Pledge::new([number; 32], Some(Deadline::from_millis(9)));
        numbered(number.into(), Vec::new()).pledged(&pledge)
    };
    let first = given(1);
    assert!(handlers.may_hear(&first));
    let unnumbered = Call::app(shop(), b"hear".to_vec(), Vec::new(), Vec::new());
    assert!(
        !handlers.may_hear(&unnumbered),
        "nobody would know it again"
    );

    // What it was answered counts, as the shard keeps that as well.
    let most = super::super::MOST_PLEDGED_BYTES;
    let now = (Deadline::from_millis(9), Deadline::ZERO);
    handlers.hear(answered(first.clone(), most), now, None);
    assert_eq!(handlers.asks_until(&first), Some(now.0));
    let another = given(2);
    assert!(!handlers.may_hear(&another), "no room");
    assert!(handlers.may_hear(&first), "it is owed already");
}
