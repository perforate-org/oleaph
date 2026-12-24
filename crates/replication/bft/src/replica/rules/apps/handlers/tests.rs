use oleaph_consensus::NodeId;
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Ahead, Call, Claim, Command, Deadline, Decide, Decision, Digest, NamespaceId, OutcallId,
    Outcalled, Outcome, Primary, Scout, Stamp, TxnId, Version,
};

use super::{Handler, Handlers, TRIES};
use crate::fixture::{Tick, committee, vouchers};
use crate::order::Order;
use crate::replica::certified::Certified;
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::listing::Parted;
use crate::replica::rules::apps::Turn;
use crate::replica::rules::fixture::{
    apply, controlling, proving, shop, side, sided, signed_for, vouched,
};
use crate::replica::rules::grounds::{Grounds, Ungrounded};
use crate::replica::terms::Terms;
use crate::view::Time;

/// Where shard 2 starts: past the first of the keys the app's handler
/// writes, `count`, and before the second, `said`.
const HALF: &[u8] = b"app/shop/d";

/// By when the call that runs the handler is to be decided.
const UNTIL: Deadline = Deadline::new(1_000);

const fn txn() -> TxnId {
    TxnId::new(7)
}

fn primary() -> Primary {
    Primary::new(NamespaceId::DEFAULT, "app/shop/count")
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
fn empty(ledger: &mut Ledger, millis: u64) {
    let time = Time::new(millis.saturating_mul(1_000_000));
    let _none = ledger.apply(&Tick::at(time, Vec::new()), &vouchers());
}

/// The handlers member 1 is to run.
fn handlers(ledger: &Ledger) -> Vec<Handler> {
    ledger.handlers(NodeId::new(1), &committee())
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
    let made = (NamespaceId::DEFAULT, call.clone());
    let ran = (Digest::component(b"asks"), Deadline::new(moment));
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
    vouched(ledger, id, ledger.prove_txn(txn()).unwrap())
}

fn is_prepared(settled: &Settled) -> bool {
    matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Prepared(_)))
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
    let commit = decide(Decision::Commit(Deadline::new(1)));
    let others = [standing(&there, 2)];
    let at = decided(&tells(&mut here, 1, &commit, &others, 4));
    let told = decide(Decision::Committed(at.moment()));
    let decision = [standing(&here, 1)];
    let _at = decided(&tells(&mut there, 2, &told, &decision, 5));
    assert_eq!(held(&here, b"app/shop/count"), Some(b".".to_vec()));
    assert!(held(&there, b"app/shop/said").is_some());

    // The shard owes it nothing any more.
    assert_eq!(handlers(&here), []);
    empty(&mut here, 1);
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
    let another = Call::answering(&other, sent.clone());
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
    let forged = vouched(&here, 2, here.prove_txn(txn()).unwrap());
    assert_eq!(tells(&mut there, 2, &second, &[forged], 2), unheard);
    // Its part is decided elsewhere.
    let aside = Primary::new(NamespaceId::DEFAULT, "app/shop/other");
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
        let handlers = here.handlers(NodeId::new(node), &committee());
        handlers.first().map(Handler::turn)
    };
    let first = (1..=4).filter(|node| turns(*node) == Some(Turn::Now));
    assert_eq!(first.count(), 1, "one goes first");
    assert_eq!(turns(9), None, "no member");
}

#[test]
fn a_handler_no_member_could_run_for_an_hour_is_dropped() {
    let [mut here, _] = due();
    let id = handler(&here).id();
    let sent: Vec<_> = here.kv().outbox().map(|(sent, _)| sent).collect();
    assert_eq!(sent, [id]);
    assert_eq!(
        here.errand(&committee()),
        Some(Deadline::new(TRIES.saturating_add(1)))
    );
    empty(&mut here, TRIES);
    assert_eq!(handlers(&here).len(), 1, "until just then");
    empty(&mut here, TRIES.saturating_add(1));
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

#[test]
fn a_handler_whose_answer_no_app_awaits_is_owed_nothing() {
    let [here, there] = due();
    let mut owed = Handlers::new();
    owed.owe(Outcalled::fired(handler(&here).id()), Deadline::new(0));
    let kept = owed.clone();
    owed.clear_but(here.kv());
    assert_eq!(owed, kept);
    owed.clear_but(there.kv());
    assert_eq!(owed, Handlers::new());
}
