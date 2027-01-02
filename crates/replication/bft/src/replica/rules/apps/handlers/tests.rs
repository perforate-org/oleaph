use std::time::Duration;

use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Ahead, Call, Claim, Command, Deadline, Decide, Decision, Digest, MessageId, Moments,
    OutcallId, Outcalled, Outcome, Primary, Scout, SpaceId, Span, Spans, Stamp, TxnId, Version,
};

use super::{Due, Handler, Handlers};
use crate::fixture::{Tick, caller, committee, ingress, kept, vouchers};
use crate::order::{Order, SignedIngress};
use crate::replica::Parted;
use crate::replica::certified::{Certified, Claim as Shown};
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::rules::apps::{Carried, Turn};
use crate::replica::rules::fixture::{
    apply, controlling, proving, seated, shop, side, sided, signed_for, vouched,
};
use crate::replica::rules::grounds::{self, Grounds, Ungrounded};
use crate::replica::terms::{Taking, Terms};
use crate::view::Time;

/// Where shard 2 starts: past the first of the keys the app's handler
/// writes, `count`, and before the second, `said`.
const HALF: &[u8] = b"app/shop/d";

/// By when the call that runs the handler is to be decided.
const UNTIL: Deadline = Deadline::from_millis(1_000);

const fn txn() -> TxnId {
    TxnId::new(7)
}

fn primary() -> Primary {
    Primary::new(SpaceId::DEFAULT, "app/shop/count")
}

/// Has the app on shard 1 set a timer, which is due already and whose
/// handler writes on both shards.
fn sets(ledger: &mut Ledger, nonce: u8) {
    let args = vec![b"0 count said".to_vec()];
    let prefixes = vec![b"count".to_vec()];
    let call = Call::app(shop(), b"later".to_vec(), prefixes, args);
    let settled = tells(ledger, 1, &Command::Call(call), &[], nonce);
    let called = matches!(
        &settled,
        Settled::Applied(Applied::Data(Outcome::Called { .. }))
    );
    assert!(called, "{settled:?}");
}

/// Both shards, on the first of which a timer is due.
fn due() -> [Ledger; 2] {
    let mut sides = [1, 2].map(|id| sided(HALF, id, proving()));
    let [here, _] = &mut sides;
    sets(here, 2);
    sides
}

/// What became of `command`, told with `proofs`, alone in the next block of
/// `ledger`, of shard `id`, which attests what one that starts over from what
/// it holds would.
fn tells(
    ledger: &mut Ledger,
    id: u64,
    command: &Command,
    proofs: &[Certified],
    nonce: u8,
) -> Settled {
    let signed = signed_for(&side(HALF, id), command, nonce);
    let order = if proofs.is_empty() {
        Order::Command(signed)
    } else {
        let grounds = Grounds::new(proofs.to_vec()).unwrap();
        grounds.order(signed).unwrap()
    };
    let settled = apply(ledger, order.encode());
    assert_eq!(ledger.attested(), ledger.afresh());
    settled
}

/// A height at `millis` that holds no command.
fn empty(ledger: &mut Ledger, moment: Deadline) {
    let _none = ledger.apply(&Tick::at(Time::at(moment), Vec::new()), &vouchers());
}

/// The handlers member 1 is to run.
fn handlers(ledger: &Ledger) -> Vec<Handler> {
    seated(1, |sitting| ledger.handlers(sitting))
}

/// The only one.
fn handler(ledger: &Ledger) -> Handler {
    let mut handlers = handlers(ledger);
    assert_eq!(handlers.len(), 1, "{handlers:?}");
    handlers.remove(0)
}

/// The first phase of `call`, which ran at `moment`, on each of the shards.
fn parts(call: &Call, moment: u64) -> [Command; 2] {
    parts_at(&primary(), call, moment)
}

/// The same, of a transaction decided at `primary`.
fn parts_at(primary: &Primary, call: &Call, moment: u64) -> [Command; 2] {
    let made = (SpaceId::DEFAULT, call.clone());
    let ran = (
        Digest::component(b"asks").into(),
        Deadline::from_millis(moment),
    );
    let mut read = Scout::default();
    read.read(b"app/shop/count".to_vec(), None);
    let shards = [1, 2].map(|id| (side(HALF, id).keys().clone(), Version::new(1)));
    let claim = Claim::new(made, ran, read, shards.to_vec()).unwrap();
    [0, 1].map(|place| {
        let ahead = Ahead::new((txn(), primary.clone(), UNTIL), claim.clone(), place).unwrap();
        Command::Ahead(Box::new(ahead))
    })
}

/// Where the transaction stands on `ledger`, of shard `id`.
fn standing(ledger: &Ledger, id: u64) -> Certified {
    vouched(ledger, id, ledger.prove(&Shown::Txn(txn())).unwrap())
}

fn is_prepared(settled: &Settled) -> bool {
    matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
    )
}

/// Has `ledger`, of the shard named, prepare the part of it told with
/// `proofs`.
fn prepares(ledger: &mut Ledger, (id, part): (u64, &Command), proofs: &[Certified], nonce: u8) {
    let settled = tells(ledger, id, part, proofs, nonce);
    assert!(is_prepared(&settled), "{settled:?}");
}

/// The moment of the decision that `settled` tells.
fn decided(settled: &Settled) -> Stamp {
    let Settled::Applied(Applied::Data(Outcome::Decided(at))) = settled else {
        panic!("{settled:?}");
    };
    *at
}

fn held(ledger: &Ledger, key: &[u8]) -> Option<Vec<u8>> {
    ledger.kv().get(key).unwrap().map(|held| held.to_vec())
}

#[test]
fn a_handler_runs_across_shards_once_the_other_is_shown_that_the_first_prepared_it() {
    let [mut here, mut there] = due();
    let handler = handler(&here);
    let [first, second] = parts(&handler.into_call(), 0);
    let unheard = Settled::Ungrounded(Ungrounded::Unheard);
    assert_eq!(tells(&mut there, 2, &second, &[], 2), unheard, "too early");
    let early = standing(&here, 1);
    assert_eq!(tells(&mut there, 2, &second, &[early], 3), unheard);

    prepares(&mut here, (1, &first), &[], 3);
    let shown = [standing(&here, 1)];
    prepares(&mut there, (2, &second), &shown, 4);

    let decide = |decision| Command::Decide(Decide::new(txn(), primary(), UNTIL, decision));
    let commit = decide(Decision::Commit(Moments::since(Deadline::from_millis(1))));
    let others = [standing(&there, 2)];
    let at = decided(&tells(&mut here, 1, &commit, &others, 4));
    let told = decide(Decision::Committed(at.moment()));
    let decision = [standing(&here, 1)];
    let _at = decided(&tells(&mut there, 2, &told, &decision, 5));
    assert_eq!(held(&here, b"app/shop/count"), Some(b".".to_vec()));
    assert!(held(&there, b"app/shop/said").is_some());

    // The shard owes it nothing any more.
    assert_eq!(handlers(&here), []);
    empty(&mut here, Deadline::from_millis(1));
    assert_eq!(here.errand(&committee()), None);
    let again = tells(&mut here, 1, &first, &[], 6);
    assert!(!is_prepared(&again), "{again:?}");
}

/// What a dishonest member says a handler is to take.
#[test]
fn a_shard_prepares_only_the_very_call_it_owes_the_handler() {
    let [mut here, mut there] = due();
    let handler = handler(&here);
    let other = Outcalled::fired(OutcallId::new(Version::new(9), 0));
    let (_, sent) = here.kv().outbox().next().unwrap();
    let another = Call::answering(&other, sent);
    let refused = tells(&mut here, 1, &parts(&another, 0)[0], &[], 3);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");

    // The shard prepared the call as it ran at one moment: the other takes
    // it as run at no other.
    let call = handler.into_call();
    let [first, _] = parts(&call, 0);
    prepares(&mut here, (1, &first), &[], 4);
    let shown = standing(&here, 1);
    let [_, changed] = parts(&call, 1);
    let other_moment = tells(&mut there, 2, &changed, &[shown], 2);
    let unfounded = Outcome::Aborted(Abort::Unfounded(txn()));
    assert_eq!(other_moment, Settled::Applied(Applied::Data(unfounded)));
}

#[test]
fn a_proof_of_another_shard_s_part_shows_nothing_of_the_first() {
    let [mut here, mut there] = due();
    let call = handler(&here).into_call();
    let [first, second] = parts(&call, 0);
    prepares(&mut here, (1, &first), &[], 3);
    let unheard = Settled::Ungrounded(Ungrounded::Unheard);
    // No committee it believes certified it.
    let forged = vouched(&here, 2, here.prove(&Shown::Txn(txn())).unwrap());
    assert_eq!(tells(&mut there, 2, &second, &[forged], 2), unheard);
    // Its part is decided elsewhere.
    let aside = Primary::new(SpaceId::DEFAULT, "app/shop/other");
    let [_, stray] = parts_at(&aside, &call, 0);
    let proof = standing(&here, 1);
    assert_eq!(tells(&mut there, 2, &stray, &[proof], 3), unheard);
    // One that takes a coordinator's word knows of no answer.
    let mut trusting = sided(HALF, 2, Terms::first());
    let shown = standing(&here, 1);
    assert_eq!(tells(&mut trusting, 2, &second, &[shown], 2), unheard);
    assert_eq!(here.kv().prepared(txn()).map(|_| ()), Some(()));
}

#[test]
fn members_take_turns_to_run_a_handler() {
    let [here, _] = due();
    let turns = |node| {
        let handlers = seated(node, |sitting| here.handlers(sitting));
        handlers.first().map(Handler::turn)
    };
    let first = (1..=4).filter(|node| turns(*node) == Some(Turn::Now));
    assert_eq!(first.count(), 1, "one goes first");
    assert_eq!(turns(9), None, "no member");
}

#[test]
fn a_handler_no_member_could_run_for_an_hour_is_dropped() {
    let [mut here, _] = due();
    let Due::Answer(id) = handler(&here).due() else {
        panic!("an answer");
    };
    let sent: Vec<_> = here.kv().outbox().map(|(sent, _)| sent).collect();
    assert_eq!(sent, [id]);
    let given_up = here.kv().now().after(Duration::from_secs(3_600));
    assert_eq!(here.errand(&committee()), Some(given_up.next()));
    empty(&mut here, given_up);
    assert_eq!(handlers(&here).len(), 1, "until just then");
    let tried = seated(1, |sitting| {
        let late = (here.kv(), given_up.next());
        here.apps().handlers(late, sitting)
    });
    assert_eq!(tried, [], "though a height has yet to drop it");
    empty(&mut here, given_up.next());
    assert_eq!(handlers(&here), []);
    assert_eq!(here.kv().outbox().count(), 0);
    assert_eq!(here.errand(&committee()), None);
    assert_eq!(held(&here, b"app/shop/count"), None, "did not run");
}

#[test]
fn a_ledger_resumes_and_splits_with_the_handlers_it_owes() {
    let [mut here, _] = due();
    sets(&mut here, 3);
    let resumed = Ledger::new(ShardState::default())
        .resume(here.encoded().stored(here.height()))
        .unwrap();
    assert_eq!(resumed.attested(), here.attested());
    assert_eq!(handlers(&resumed), handlers(&here));
    let parted = Parted::new(here.state().clone(), controlling(proving()));
    let born = Ledger::born(parted.with(here.apps().split_off())).unwrap();
    assert_eq!(born.attested(), born.afresh(), "the tree it starts with");
    assert_eq!(handlers(&born), handlers(&here));
    assert_eq!(handlers(&born).len(), 2);
}

#[test]
fn a_shard_that_proves_nothing_drops_a_handler_it_cannot_run() {
    let mut here = sided(HALF, 1, Terms::first());
    sets(&mut here, 2);
    assert_eq!(handlers(&here), []);
    assert_eq!(here.kv().outbox().count(), 0);
}

/// How long a message may wait: an hour.
const LIFE: Duration = Duration::from_secs(3_600);

/// Has the app on shard `id` send `hear` a message as `arg` says, in a call
/// that declares `prefix`, whose keys that shard holds.
fn sends(ledger: &mut Ledger, (id, prefix): (u64, &str), nonce: u8, arg: &str) {
    let args = vec![arg.as_bytes().to_vec()];
    let call = Call::app(shop(), b"tell".to_vec(), vec![prefix.into()], args);
    let settled = tells(ledger, id, &Command::Call(call), &[], nonce);
    let called = matches!(
        &settled,
        Settled::Applied(Applied::Data(Outcome::Called { .. }))
    );
    assert!(called, "{settled:?}");
}

/// Brings `ledger` what shard `id` shows.
fn carries(ledger: &mut Ledger, carried: &Carried) -> Settled {
    let settled = apply(ledger, Order::Carry(carried.encode().unwrap()).encode());
    assert_eq!(ledger.attested(), ledger.afresh());
    settled
}

/// The only letter of `ledger`, of shard 2, with the proof that it was sent.
fn letter(ledger: &Ledger) -> (MessageId, Carried) {
    let letters = seated(1, |sitting| ledger.letters(sitting));
    let [letter] = letters.as_slice() else {
        panic!("{letters:?}");
    };
    let proof = ledger.prove(&Shown::Sent([letter.id()].into())).unwrap();
    let carried = Carried::Sent([letter.id()].into(), vouched(ledger, 2, proof));
    (letter.message(), carried)
}

/// Both shards, of which the second sent the first a message for keys on
/// both, as `arg` says, and brought it: with which message.
fn brought(arg: &str) -> ([Ledger; 2], MessageId, Carried) {
    let [mut here, mut there] = [1, 2].map(|id| sided(HALF, id, proving()));
    sends(&mut there, (2, "said"), 2, arg);
    let (id, message) = letter(&there);
    assert_eq!(carries(&mut here, &message), Settled::Carried);
    ([here, there], id, message)
}

/// What `ledger`, of shard 1, shows that message `id` came to, if it does.
fn taken(ledger: &Ledger, id: MessageId) -> Option<(String, Carried)> {
    let certified = vouched(ledger, 1, ledger.prove(&Shown::Taken([id].into())).unwrap());
    let terms = proving();
    let Taking::Proven(peers) = terms.taking(SpaceId::DEFAULT) else {
        panic!("proven");
    };
    let shown = grounds::open(peers, &certified).map(|open| open.taken(id));
    let Some(Ok(came)) = shown else {
        panic!("{shown:?}");
    };
    came.map(|came| (format!("{came:?}"), Carried::Taken([id].into(), certified)))
}

/// Decides the transaction, prepared on both shards, at `past`.
fn commits([here, there]: [&mut Ledger; 2], past: u64, nonce: u8) {
    let decide = |decision| Command::Decide(Decide::new(txn(), primary(), UNTIL, decision));
    let commit = decide(Decision::Commit(Moments::since(Deadline::from_millis(
        past,
    ))));
    let others = [standing(there, 2)];
    let at = decided(&tells(here, 1, &commit, &others, nonce));
    let told = decide(Decision::Committed(at.moment()));
    let decision = [standing(here, 1)];
    let _at = decided(&tells(there, 2, &told, &decision, nonce));
}

#[test]
fn a_message_runs_across_shards_and_its_sender_is_shown_the_reply() {
    let ([mut here, mut there], id, message) = brought("shop 5 count said");
    assert!(taken(&here, id).is_none(), "did not run yet");
    let handler = handler(&here);
    assert_eq!(handler.due(), Due::Message(id));
    assert_eq!(carries(&mut here, &message), Settled::Carried, "again");
    assert_eq!(handlers(&here).len(), 1);

    let [first, second] = parts(&handler.into_call(), 0);
    let unheard = Settled::Ungrounded(Ungrounded::Unheard);
    assert_eq!(tells(&mut there, 2, &second, &[], 3), unheard);
    prepares(&mut here, (1, &first), &[], 2);
    let shown = [standing(&here, 1)];
    prepares(&mut there, (2, &second), &shown, 4);
    commits([&mut here, &mut there], 1, 5);

    assert_eq!(handlers(&here), []);
    let (came, reply) = taken(&here, id).unwrap();
    assert!(came.contains("Replied"), "{came}");
    assert_eq!(carries(&mut there, &reply), Settled::Carried);
    assert_eq!(there.kv().outbox().count(), 0);
    // Brought again, it is known, and does not run again.
    assert_eq!(carries(&mut here, &message), Settled::Carried);
    assert_eq!(handlers(&here), []);
    let again = tells(&mut here, 1, &first, &[], 7);
    assert!(!is_prepared(&again), "{again:?}");
}

#[test]
fn a_shard_prepares_only_the_very_message_it_was_brought() {
    let ([mut here, _], _, _) = brought("shop 5 count said");
    let call = handler(&here).into_call();
    let delivery = call.delivery().unwrap();
    let prefixes = vec![b"count".to_vec(), b"said".to_vec()];
    let args = vec![b"6".to_vec()];
    let other = Call::app(shop(), b"hear".to_vec(), prefixes, args).delivering(delivery);
    let refused = tells(&mut here, 1, &parts(&other, 0)[0], &[], 2);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");
}

#[test]
fn an_app_s_message_to_its_own_shard_and_another_runs_across_them() {
    let [mut here, mut there] = [1, 2].map(|id| sided(HALF, id, proving()));
    sends(&mut here, (1, "count"), 2, "shop 5 count said");
    assert_eq!(seated(1, |sitting| here.letters(sitting)), []);
    let handler = handler(&here);
    let Due::Message(id) = handler.due() else {
        panic!("{handler:?}");
    };
    let [first, second] = parts(&handler.into_call(), 0);
    prepares(&mut here, (1, &first), &[], 3);
    let shown = [standing(&here, 1)];
    prepares(&mut there, (2, &second), &shown, 2);
    commits([&mut here, &mut there], 1, 4);
    assert_eq!(handlers(&here), []);
    assert_eq!(here.kv().outbox().count(), 0, "the reply was handed on");
    assert!(taken(&here, id).is_none(), "no other shard asks");
}

/// The keys the message is for lie on one shard, and what it asks for is
/// handled on another.
#[test]
fn a_message_that_turns_out_to_reach_another_shard_runs_across_them() {
    let ([here, _], id, _) = brought("shop far count");
    assert!(taken(&here, id).is_none(), "not refused");
    assert_eq!(handler(&here).due(), Due::Message(id));
}

#[test]
fn a_message_no_member_could_run_in_time_came_too_late() {
    let ([mut here, _], id, message) = brought("shop 5 count said");
    let until = handler(&here).into_call().delivery().unwrap().until();
    assert!(until > Deadline::ZERO.after(LIFE));
    assert_eq!(here.errand(&committee()), Some(until.next()));
    empty(&mut here, until);
    assert_eq!(handlers(&here).len(), 1, "until just then");
    empty(&mut here, until.next());
    assert_eq!(handlers(&here), []);
    assert_eq!(here.attested(), here.afresh());
    let (came, _) = taken(&here, id).unwrap();
    assert!(came.contains("Expired"), "{came}");
    assert_eq!(carries(&mut here, &message), Settled::Carried);
    assert_eq!(handlers(&here), []);
}

/// Its sender is not told that it came too late while a part prepared in
/// time takes it.
#[test]
fn a_message_prepared_in_time_is_not_late_until_it_is_decided() {
    for commit in [true, false] {
        let ([mut here, mut there], id, _) = brought("shop 5 count said");
        let call = handler(&here).into_call();
        let [first, second] = parts(&call, 0);
        prepares(&mut here, (1, &first), &[], 2);
        assert_eq!(here.errand(&committee()), None, "nothing to wake for");
        let shown = [standing(&here, 1)];
        prepares(&mut there, (2, &second), &shown, 3);
        let late = call.delivery().unwrap().until().next();
        empty(&mut here, late);
        assert!(taken(&here, id).is_none());
        assert_eq!(handlers(&here).len(), 1, "for a member to resolve");
        // Signed as late as it comes.
        let decision = if commit {
            Decision::Commit(Moments::since(late))
        } else {
            Decision::Abort
        };
        let decide = Command::Decide(Decide::new(txn(), primary(), UNTIL, decision));
        let payload = decide.encode().unwrap().payload().to_vec();
        let expiry = late.nanos().saturating_add(100);
        let signed = SignedIngress::sign(
            &caller(),
            &kept(&side(HALF, 1)),
            ingress(expiry, 4, payload),
        );
        let grounds = Grounds::new(vec![standing(&there, 2)]).unwrap();
        let time = Time::at(late);
        let order = grounds.order(signed).unwrap().encode();
        let settled = here.apply(&Tick::at(time, vec![order]), &vouchers());
        assert_eq!(here.attested(), here.afresh());
        let (came, _) = taken(&here, id).unwrap_or_else(|| panic!("{settled:?}"));
        assert_eq!(came.contains("Replied"), commit, "{came}");
        assert_eq!(came.contains("Expired"), !commit, "{came}");
    }
}

#[test]
fn a_message_for_no_app_there_is_refused_at_once() {
    let ([here, _], id, _) = brought("cart 5 count said");
    assert_eq!(handlers(&here), []);
    let (came, _) = taken(&here, id).unwrap();
    assert!(came.contains("Refused"), "{came}");
}

#[test]
fn a_shard_that_proves_nothing_refuses_a_message_for_several() {
    let mut here = sided(HALF, 1, Terms::first());
    sends(&mut here, (1, "count"), 2, "shop 5 count said");
    assert_eq!(handlers(&here), []);
    assert_eq!(here.kv().outbox().count(), 0);
}

#[test]
fn a_ledger_resumes_and_splits_with_the_messages_it_was_brought() {
    let ([mut here, _], id, _) = brought("shop 5 count said");
    sets(&mut here, 2);
    let resumed = Ledger::new(ShardState::default())
        .resume(here.encoded().stored(here.height()))
        .unwrap();
    assert_eq!(resumed.attested(), here.attested());
    assert_eq!(handlers(&resumed), handlers(&here));
    assert_eq!(handlers(&resumed).len(), 2);
    let mut kept = here.apps().split_off().handlers;
    kept.clear_but((here.shard(), here.kv()), Deadline::ZERO);
    assert!(kept.until(Due::Message(id)).is_some());
    // The other half takes only those whose first key it holds.
    kept.clear_but((&side(HALF, 2), here.kv()), Deadline::ZERO);
    assert!(kept.until(Due::Message(id)).is_none());
}

#[test]
fn members_take_turns_to_run_a_message() {
    let ([here, _], _, _) = brought("shop 5 count said");
    let first = (1..=4).filter(|node| {
        let handlers = seated(*node, |sitting| here.handlers(sitting));
        handlers.first().map(Handler::turn) == Some(Turn::Now)
    });
    assert_eq!(first.count(), 1, "one goes first");
}

#[test]
fn a_handler_whose_answer_no_app_awaits_is_owed_nothing() {
    let [here, there] = due();
    let Due::Answer(id) = handler(&here).due() else {
        panic!("a timer's");
    };
    let mut owed = Handlers::new();
    owed.owe(Outcalled::fired(id), Deadline::ZERO);
    let kept = owed.clone();
    owed.clear_but((here.shard(), here.kv()), Deadline::ZERO);
    assert_eq!(owed, kept);
    owed.clear_but((here.shard(), there.kv()), Deadline::ZERO);
    assert_eq!(owed, Handlers::new());
}

#[test]
fn a_handlers_part_tells_whether_another_shard_decides_it() {
    let (ours, theirs) = (SpaceId::DEFAULT, SpaceId::new(9));
    let held = Spans::from(Span::FULL);
    assert_eq!(Command::Tick.decided_elsewhere(ours, &held), None);
    let args = vec![b"0 count said".to_vec()];
    let call = Call::app(shop(), b"later".to_vec(), vec![b"count".to_vec()], args);
    for part in parts_at(&Primary::new(theirs, "a"), &call, 1) {
        assert_eq!(part.decided_elsewhere(ours, &held), Some(theirs));
        assert_eq!(part.decided_elsewhere(theirs, &held), None, "here");
    }
}

mod answers;
mod pledges;
