use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_shard::{Applied, ShardId, ShardState};
use oleaph_storage::{
    Abort, Call, Command, Contents, Deadline, Delivery, Draft, End, Hand, Handing, KvState,
    MessageId, NamespaceId, OutcallId, Outcome, Passage, Prepare, Primary, Span, Unhanded, Version,
    Way,
};

use super::{Carried, Incoming, Letter, Letters};
use crate::committee::Conveyance;
use crate::fixture::{Tick, committee, vouchers};
use crate::order::Order;
use crate::replica::certified::{Certified, Claim};
use crate::replica::feeds::Feeds;
use crate::replica::ledger::{Ledger, Settled, reunite};
use crate::replica::listing::Parted;
use crate::replica::rules::apps::Turn;
use crate::replica::rules::fixture::{
    apply, controlling, install, peer, proving, shop, side, signed_for, vouched,
};
use crate::replica::rules::grounds;
use crate::replica::terms::{Granted, Peers, Setting, Taking, Terms};
use crate::view::Time;

/// Where shard 2 starts: past what the app notes.
const HALF: &[u8] = b"app/shop/t";

/// The key prefixes of the app that shard 1 holds and it notes on.
const NOTES: [&str; 2] = ["count", "said"];

/// Shard `id` on `terms`, on which the tests' client installed the app.
fn on(id: u64, terms: Terms) -> Ledger {
    let state = ShardState::new(side(HALF, id), KvState::default());
    let mut ledger = Ledger::new(state).on(controlling(terms));
    let installed = commands(&mut ledger, id, &install(), 1);
    assert!(matches!(installed, Settled::Applied(_)), "{installed:?}");
    ledger
}

fn ledger(id: u64) -> Ledger {
    on(id, proving())
}

/// What became of `command` alone in the next block of `ledger`, of shard
/// `id`.
fn commands(ledger: &mut Ledger, id: u64, command: &Command, nonce: u8) -> Settled {
    let signed = signed_for(&side(HALF, id), command, nonce);
    apply(ledger, Order::Command(signed).encode())
}

/// Has the app on shard 1 send `hear` a message as `arg` says.
fn tells(ledger: &mut Ledger, nonce: u8, arg: &str) {
    asks(ledger, 1, &NOTES, nonce, arg);
}

/// Has the app on shard `id` send `hear` a message as `arg` says, in a call
/// that declares `prefixes`.
fn asks(ledger: &mut Ledger, id: u64, prefixes: &[&str], nonce: u8, arg: &str) {
    let prefixes = prefixes.iter().map(|prefix| prefix.as_bytes().to_vec());
    let args = vec![arg.as_bytes().to_vec()];
    let call = Call::app(shop(), b"tell".to_vec(), prefixes.collect(), args);
    let settled = commands(ledger, id, &Command::Call(call), nonce);
    assert!(
        matches!(
            settled,
            Settled::Applied(Applied::Data(Outcome::Called { .. }))
        ),
        "{settled:?}"
    );
}

/// The messages member 1 is to carry.
fn letters(ledger: &Ledger) -> Vec<Letter> {
    ledger.letters(NodeId::new(1), &committee())
}

/// The only one.
fn letter(ledger: &Ledger) -> Letter {
    let mut letters = letters(ledger);
    assert_eq!(letters.len(), 1, "{letters:?}");
    letters.remove(0)
}

/// What `ledger`, of shard `id`, shows for `claim`.
fn shown(ledger: &Ledger, id: u64, claim: &Claim) -> Certified {
    vouched(ledger, id, ledger.prove(claim).unwrap())
}

/// The proof from shard `from` that an app there sent `id`.
fn sent(ledger: &Ledger, from: u64, id: OutcallId) -> Carried {
    let certified = shown(ledger, from, &Claim::Sent(id));
    assert!(certified.claims_sent(id));
    Carried::Sent(id, certified)
}

/// The proof from shard `from` of what message `id` came to there.
fn taken(ledger: &Ledger, from: u64, id: MessageId) -> Carried {
    let certified = shown(ledger, from, &Claim::Taken(id));
    assert!(certified.claims_taken(id));
    Carried::Taken(id, certified)
}

/// What became of `carried` alone in the next block of `ledger`, which
/// attests what one that starts over from what it holds would.
fn carry(ledger: &mut Ledger, carried: &Carried) -> Settled {
    let bytes = carried.encode().unwrap();
    assert_eq!(Carried::decode(&bytes).as_ref(), Ok(carried));
    let foretold = ledger.takes(&bytes);
    let settled = apply(ledger, Order::Carry(bytes).encode());
    if let Err(disallowed) = foretold {
        assert_eq!(settled, Settled::Disallowed(disallowed));
    }
    assert_eq!(ledger.attested(), ledger.afresh());
    settled
}

/// Why `carried` brought `ledger` nothing.
fn refused(ledger: &mut Ledger, carried: &Carried) -> String {
    let settled = carry(ledger, carried);
    let Settled::Disallowed(why) = settled else {
        panic!("taken: {settled:?}");
    };
    why.to_string()
}

/// A height at `millis` that holds no command.
fn empty(ledger: &mut Ledger, millis: u64) {
    let time = Time::new(millis.saturating_mul(1_000_000));
    let _none = ledger.apply(&Tick::at(time, Vec::new()), &vouchers());
}

/// What the app's handler on shard 1 noted: how often, and the last.
fn noted(ledger: &Ledger) -> (usize, String) {
    let held = |key: &[u8]| {
        let value = ledger.kv().get(key).unwrap();
        value.map_or_else(Vec::new, std::borrow::Cow::into_owned)
    };
    let said = String::from_utf8_lossy(&held(b"app/shop/said")).into_owned();
    (held(b"app/shop/count").len(), said)
}

#[test]
fn a_message_runs_once_on_the_shard_of_its_keys_and_its_reply_is_handed_on() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let letter = letter(&here);
    assert_eq!(letter.home(), b"app/shop/x");
    assert_eq!(noted(&here).0, 0, "awaits the reply");
    assert_eq!(here.errand(&committee()), None, "nothing to wake for");

    let message = sent(&here, 1, letter.id());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let first = there.kv().version();
    assert_eq!(carry(&mut there, &message), Settled::Carried, "again");
    assert_eq!(there.kv().version(), first, "runs once");

    let reply = taken(&there, 2, letter.message());
    assert_eq!(carry(&mut here, &reply), Settled::Carried);
    let (count, said) = noted(&here);
    assert_eq!(count, 1);
    assert!(said.ends_with("heard"), "{said}");
    assert_eq!(letters(&here), []);
    assert_eq!(refused(&mut here, &reply), "no app awaits the reply");
    assert_eq!(noted(&here).0, 1, "once");
}

#[test]
fn a_reply_is_for_the_message_it_names_alone() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    tells(&mut here, 3, "shop 5 x");
    let [first, second] = <[Letter; 2]>::try_from(letters(&here)).unwrap();
    let message = sent(&here, 1, first.id());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let Carried::Taken(_, certified) = taken(&there, 2, first.message()) else {
        panic!("taken");
    };
    let unanswered = Carried::Taken(second.message(), certified);
    assert_eq!(refused(&mut here, &unanswered), "no reply");
    let Carried::Sent(_, first_alone) = message else {
        panic!("sent");
    };
    let unsent = Carried::Sent(second.id(), first_alone);
    assert_eq!(refused(&mut there, &unsent), "no message");
}

#[test]
fn a_reply_is_not_for_a_message_another_shard_sent_as_the_same_outcall() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    asks(&mut there, 2, &["x"], 2, "shop 5");
    let (one, other) = (letter(&here), letter(&there));
    assert_eq!(one.id(), other.id());
    assert_ne!(one.message(), other.message());
    assert_eq!(
        carry(&mut there, &sent(&here, 1, one.id())),
        Settled::Carried
    );
    let reply = taken(&there, 2, one.message());
    assert_eq!(refused(&mut there, &reply), "no app awaits the reply");
    assert_eq!(letters(&there), [other]);
}

#[test]
fn a_message_for_more_than_the_shard_holds_is_refused_to_its_app() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    asks(&mut there, 2, &["x"], 2, "shop 5");
    let letter = letter(&there);
    let message = sent(&there, 2, letter.id());
    assert_eq!(carry(&mut here, &message), Settled::Carried);
    assert_eq!(noted(&here).0, 0, "did not run");
    let reply = taken(&here, 1, letter.message());
    let Carried::Taken(id, certified) = &reply else {
        panic!("taken");
    };
    let terms = proving();
    let Taking::Proven(peers) = terms.taking(NamespaceId::DEFAULT) else {
        panic!("proven");
    };
    let came = grounds::open(peers, certified).unwrap().taken(*id).unwrap();
    assert!(format!("{came:?}").contains("Refused"), "{came:?}");
    // The handler may not note on shard 2, which answers the message
    // all the same.
    assert_eq!(carry(&mut there, &reply), Settled::Carried);
    assert_eq!(letters(&there), []);
}

/// The keys of the app before those shard 2 holds, which a message for all
/// its keys is for first, and those after them.
fn spans() -> [Span; 2] {
    let of = |from: &[u8], to: &[u8]| Span::new(from, End::Before(to.to_vec())).unwrap();
    [
        of(b"app/shop/", b"app/shop/b"),
        of(b"app/shop/b", b"app/shop/c"),
    ]
}

/// Shard 1 as the registry it follows has it give `span` to shard 2, and
/// what holds the span still there and has it prepare its part.
fn giving(span: &Span) -> (Ledger, [Command; 2]) {
    let until = Deadline::new(1_000);
    let [here, there] = [1, 2].map(|id| side(HALF, id));
    let conveyance = Conveyance::new(span.clone(), &here, &there, until).unwrap();
    let id = conveyance.id();
    let peers = [1, 2].into_iter().fold(Peers::none(), |peers, shard| {
        peers.with(ShardId::new(shard), peer(shard))
    });
    let granted = Granted::new(BTreeSet::new(), Feeds::none()).conveying(conveyance);
    let follows = Setting::Follow(ShardId::new(9));
    let mut terms = Terms::first().with(Setting::Prove).with(follows);
    terms.follow(1, peers, granted);
    let primary = Primary::new(NamespaceId::DEFAULT, "a");
    let nothing = Draft::new(Version::ZERO).into_part(NamespaceId::DEFAULT);
    let handing = Handing::new(Way::Give, span.clone(), Contents::new([0; 32]));
    let part = nothing.handing(handing);
    let passage = Passage::new(id, primary.clone(), until, span.clone());
    let prepare = Prepare::alone(id, primary, until, part).unwrap();
    let steps = [
        Command::Hand(Hand::Still(passage)),
        Command::Prepare(prepare),
    ];
    (on(1, terms), steps)
}

#[test]
fn keys_a_message_came_for_are_not_given_away() {
    let mut there = ledger(2);
    asks(&mut there, 2, &["x"], 2, "shop 5");
    let message = sent(&there, 2, letter(&there).id());
    let busy = Abort::Unhanded(Unhanded::Busy);
    let [first, beside] = spans();
    for (span, is_busy) in [(first, true), (beside, false)] {
        let (mut here, [_, prepare]) = giving(&span);
        assert_eq!(carry(&mut here, &message), Settled::Carried);
        let settled = commands(&mut here, 1, &prepare, 2);
        let Settled::Applied(Applied::Data(Outcome::Aborted(abort))) = settled else {
            panic!("{settled:?}");
        };
        assert_eq!(abort == busy, is_busy, "{abort:?}");
    }
}

#[test]
fn a_message_for_keys_that_change_hands_is_brought_again() {
    let mut there = ledger(2);
    asks(&mut there, 2, &["x"], 2, "shop 5");
    let message = sent(&there, 2, letter(&there).id());
    let [first, beside] = spans();
    let (mut here, [still, _]) = giving(&first);
    let held = commands(&mut here, 1, &still, 2);
    let committed = Outcome::Committed(here.kv().version());
    assert_eq!(held, Settled::Applied(Applied::Data(committed)));
    assert_eq!(refused(&mut here, &message), "its keys are changing hands");
    let (mut other, [aside, _]) = giving(&beside);
    let _held = commands(&mut other, 1, &aside, 2);
    assert_eq!(carry(&mut other, &message), Settled::Carried);
}

#[test]
fn a_message_is_for_the_shard_of_its_keys_alone() {
    let mut here = ledger(1);
    tells(&mut here, 2, "shop 5 x");
    let message = sent(&here, 1, letter(&here).id());
    assert_eq!(refused(&mut here, &message), "it is for another shard");
}

#[test]
fn a_shard_takes_nothing_no_peer_vouches_for() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let id = letter(&here).id();
    let nobody = "no peer's committee certified it";
    // The committee of shard 2 signs in a domain of its own.
    let forged = Carried::Sent(id, shown(&here, 2, &Claim::Sent(id)));
    assert_eq!(refused(&mut there, &forged), nobody);
    let garbled = apply(&mut there, Order::Carry(vec![9]).encode());
    assert!(matches!(garbled, Settled::Disallowed(_)), "{garbled:?}");
    // One that believes no peer takes no proof.
    let mut alone = on(2, Terms::first().with(Setting::Prove));
    let message = sent(&here, 1, id);
    assert_eq!(refused(&mut alone, &message), nobody);
    let mut trusting = on(2, Terms::first());
    assert_eq!(refused(&mut trusting, &message), nobody);
}

#[test]
fn a_shard_that_proves_nothing_refuses_messages_for_others() {
    let mut here = on(1, Terms::first());
    tells(&mut here, 2, "shop 5 x");
    assert_eq!(letters(&here), []);
    let (count, said) = noted(&here);
    assert_eq!(count, 1);
    assert!(!said.ends_with("heard"), "{said}");
}

#[test]
fn a_message_that_finds_no_fuel_is_brought_again() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    // More than half of what a height may burn.
    tells(&mut here, 2, "shop 600000000 x");
    let greedy = sent(&here, 1, letter(&here).id());
    let greedy = Order::Carry(greedy.encode().unwrap()).encode();
    tells(&mut here, 3, "shop 5 x");
    let next = sent(&here, 1, letters(&here).last().unwrap().id());
    let next = Order::Carry(next.encode().unwrap()).encode();
    let height = there.height().get().checked_add(1).unwrap();
    let block = Tick::at(Time::new(height), vec![greedy, next.clone()]);
    let settled = there.apply(&block, &vouchers());
    assert_eq!(settled.first(), Some(&Settled::Carried));
    assert!(
        matches!(settled.last(), Some(Settled::Disallowed(_))),
        "{settled:?}"
    );
    assert_eq!(apply(&mut there, next), Settled::Carried);
}

#[test]
fn a_message_that_met_a_locked_key_is_brought_again() {
    let mut letters = Letters::new();
    let id = OutcallId::new(Version::new(1), 0);
    let delivery = Delivery::of(b"one", Deadline::new(5));
    let incoming = || Incoming {
        sent: id,
        delivery,
        home: b"k".to_vec(),
    };
    let now = Deadline::new(1);
    assert!(!letters.keep(incoming(), Some(Applied::Locked), now));
    assert_eq!(letters.content(delivery.id()), None);
    assert!(letters.keep(incoming(), None, now));
    assert!(letters.content(delivery.id()).is_some());
}

#[test]
fn a_message_and_its_reply_are_proved_at_the_heights_that_held_them() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let letter = letter(&here);
    let message = sent(&here, 1, letter.id());
    let untaken = (there.height(), there.attested());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let (sending, taking) = (
        (here.height(), here.attested()),
        (there.height(), there.attested()),
    );
    let (send, take) = (Claim::Sent(letter.id()), Claim::Taken(letter.message()));
    for ledger in [&mut here, &mut there] {
        empty(ledger, 1);
    }
    let proof = here.prove_back(sending.0, &send).unwrap().unwrap();
    assert!(proof.sent(sending.1, letter.id()).unwrap().is_some());
    for ((height, root), held) in [(taking, true), (untaken, false)] {
        let back = there.prove_back(height, &take).unwrap().unwrap();
        let came = back.taken(root, letter.message()).unwrap();
        assert_eq!(came.is_some(), held);
    }

    let reply = taken(&there, 2, letter.message());
    assert_eq!(carry(&mut here, &reply), Settled::Carried);
    assert_eq!(
        here.prove_back(sending.0, &send).unwrap(),
        None,
        "answered since"
    );
}

#[test]
fn what_a_message_came_to_is_kept_an_hour_past_its_life() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let letter = letter(&here);
    let message = sent(&here, 1, letter.id());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let kept = |ledger: &Ledger| {
        let claim = Claim::Taken(letter.message());
        shown(ledger, 2, &claim).claims_taken(letter.message())
    };
    let hour = super::KEEPS;
    empty(&mut there, hour.saturating_mul(2));
    assert!(kept(&there), "until just then");
    empty(&mut there, hour.saturating_mul(2).saturating_add(1));
    assert!(!kept(&there), "forgotten");
    assert_eq!(there.attested(), there.afresh());
    // It says that it cannot tell, rather than run it again.
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    assert!(kept(&there), "for its sender to learn");
}

#[test]
fn a_ledger_resumes_with_what_messages_came_to() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    for (nonce, arg) in [(2, "shop 5 x"), (3, "shop 5 y")] {
        tells(&mut here, nonce, arg);
    }
    for letter in letters(&here) {
        let message = sent(&here, 1, letter.id());
        assert_eq!(carry(&mut there, &message), Settled::Carried);
    }
    let resumed = Ledger::new(ShardState::default())
        .resume(there.encoded().stored(there.height()))
        .unwrap();
    assert_eq!(resumed.attested(), there.attested());
    for letter in letters(&here) {
        let reply = taken(&resumed, 2, letter.message());
        assert_eq!(carry(&mut here, &reply), Settled::Carried);
    }
    assert_eq!(noted(&here).0, 2);
}

#[test]
fn a_shard_made_by_a_split_still_tells_what_messages_came_to() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let letter = letter(&here);
    let message = sent(&here, 1, letter.id());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let parted = Parted::new(there.state().clone(), controlling(proving()));
    let born = Ledger::born(parted.with(there.apps().split_off())).unwrap();
    assert_eq!(born.attested(), born.afresh(), "the tree it starts with");
    let reply = taken(&born, 2, letter.message());
    assert_eq!(carry(&mut here, &reply), Settled::Carried);
    assert_eq!(noted(&here).0, 1);
}

#[test]
fn a_shard_made_of_several_still_tells_what_messages_came_to() {
    let (mut here, mut there) = (ledger(1), ledger(2));
    tells(&mut here, 2, "shop 5 x");
    let letter = letter(&here);
    let message = sent(&here, 1, letter.id());
    assert_eq!(carry(&mut there, &message), Settled::Carried);
    let reunited = reunite([ledger(1), there]).unwrap();
    let born = Ledger::born(reunited).unwrap();
    let _told = taken(&born, 1, letter.message());
}

#[test]
fn members_take_turns_to_carry() {
    let mut here = ledger(1);
    tells(&mut here, 2, "shop 5 x");
    let first = (1..=4).filter(|node| {
        let letters = here.letters(NodeId::new(*node), &committee());
        letters
            .first()
            .is_some_and(|letter| letter.turn() == Turn::Now)
    });
    assert_eq!(first.count(), 1, "one goes first");
    assert_eq!(here.letters(NodeId::new(9), &committee()), [], "no member");
}
