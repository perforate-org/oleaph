//! Calls across shards that await the answers to requests to the web.

use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_crypto::Principal;
use oleaph_storage::{
    Call, Claim, DaemonCall, DaemonName, DaemonTurn, Digest, Install, Moments, Random, Response,
    Scout, SpaceId, TxnId, Version,
};

use super::{
    Abort, Ahead, Applied, Command, Deadline, Decide, Decision, HALF, Handler, Ledger, Order,
    Outcome, Primary, Settled, ShardState, Shown, Terms, decided, handler, handlers, held, seated,
    shop, side, sided, vouched,
};
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, caller, key, vouchers};
use crate::replica::certified::Certified;
use crate::replica::rules::fixture::{awaited_for, proving, with_value};
use crate::replica::rules::grounds::{Grounds, Ungrounded};
use crate::replica::{Question, given, statement};
use crate::view::Time;

/// By when whoever makes the call means to have decided it.
const UNTIL: Deadline = Deadline::from_millis(5_000);

const COUNT: &[u8] = b"app/shop/count";

const SAID: &[u8] = b"app/shop/said";

/// Writes on both shards, the second time once it paid.
const PAYS: &str = "write count, read said, pay, write said";

const TXN: TxnId = TxnId::new(7);

/// Both shards, the moment of their last block in milliseconds, and how many
/// commands came.
struct Pair {
    sides: [Ledger; 2],
    at: u64,
    made: u8,
}

/// A turn of a transaction.
type Of = (TxnId, u32);

impl Pair {
    /// The first shard gave a call that does `steps` the value it asked for.
    fn of(steps: &str) -> (Self, Call) {
        Self::reaching(&["count", "said"], steps)
    }

    /// The shards, which believe the committees that `terms` say.
    fn on(terms: &Terms) -> Self {
        let [here, there] = [1, 2].map(|id| sided(HALF, id, terms.clone()));
        Self {
            sides: [here.dealt(&vouchers()), there],
            at: 1_000,
            made: 9,
        }
    }

    /// As [`Pair::of`], of one that is only for the keys that start as `prefixes`
    /// say.
    fn reaching(prefixes: &[&str], steps: &str) -> (Self, Call) {
        let mut pair = Self::on(&proving());
        let pledged = pair.pledged((prefixes, steps), 1);
        assert_eq!(handler(&pair.sides[0]).into_call(), pledged);
        (pair, pledged)
    }

    /// The call for `prefixes` that does `steps`, whose number is all `number`, with
    /// the value that the first shard gave it.
    fn pledged(&mut self, (prefixes, steps): (&[&str], &str), number: u8) -> Call {
        let prefixes = prefixes.iter().map(|prefix| prefix.as_bytes().to_vec());
        let prefixes = prefixes.collect();
        let call = Call::app(shop(), b"steps".to_vec(), prefixes, vec![steps.into()]);
        let call = call.told_apart([number; 16]);
        let asks = call.clone().drawing(Some(Random::Wanted));
        let order = self.order(0, &Command::Call(asks), &[]);
        self.at = self.at.checked_add(1).unwrap();
        let tick = Tick::at(Time::at(self.now()), vec![order]);
        let given = with_value(&mut self.sides[0], &tick, 9);
        let [Settled::Applied(Applied::Data(Outcome::Pledged { pledge, .. }))] = &given[..] else {
            panic!("{given:?}");
        };
        call.pledged(pledge)
    }

    const fn now(&self) -> Deadline {
        Deadline::from_millis(self.at)
    }

    fn order(&mut self, place: usize, command: &Command, proofs: &[Certified]) -> Vec<u8> {
        self.made = self.made.checked_add(1).unwrap();
        let id = u64::try_from(place).unwrap().checked_add(1).unwrap();
        let signed = awaited_for(&side(HALF, id), command, self.made);
        let order = if proofs.is_empty() {
            Order::Command(signed)
        } else {
            Grounds::new(proofs.to_vec())
                .unwrap()
                .order(signed)
                .unwrap()
        };
        order.encode()
    }

    /// What became of `orders` in the next block of the shard at `place`, as one
    /// that starts over from what it holds would have it.
    fn block(&mut self, place: usize, orders: Vec<Vec<u8>>) -> Vec<Settled> {
        self.at = self.at.checked_add(1).unwrap();
        let tick = Tick::at(Time::at(self.now()), orders);
        let ledger = &mut self.sides[place];
        let settled = ledger.apply(&tick, &vouchers());
        assert_eq!(ledger.attested(), ledger.afresh());
        let stored = ledger.encoded().stored(ledger.height());
        let resumed = Ledger::new(ShardState::default()).resume(stored).unwrap();
        assert_eq!(resumed.attested(), ledger.attested());
        assert_eq!(handlers(&resumed), handlers(ledger));
        settled
    }

    fn tells(&mut self, place: usize, command: &Command, proofs: &[Certified]) -> Settled {
        let order = self.order(place, command, proofs);
        self.block(place, vec![order]).remove(0)
    }

    /// Where `txn` stands on the shard at `place`.
    fn standing(&self, place: usize, txn: TxnId) -> Certified {
        let ledger = &self.sides[place];
        let id = u64::try_from(place).unwrap().checked_add(1).unwrap();
        vouched(ledger, id, ledger.prove(&Shown::Txn(txn)).unwrap())
    }

    /// The part that the shard at `place` is to hold of `call`, for a turn of a
    /// transaction.
    fn part(&self, place: usize, call: &Call, (txn, turn): Of) -> Command {
        let mut read = Scout::default();
        let steps = String::from_utf8(call.args().concat()).unwrap();
        for step in steps.split(", ") {
            if let Some((_, name)) = step.split_once(' ') {
                read.read(format!("app/shop/{name}").into_bytes(), None);
            }
        }
        let shards = [1, 2].map(|id| (side(HALF, id).keys().clone(), Version::new(1)));
        let made = (SpaceId::DEFAULT, call.clone());
        let ran = (Digest::component(b"asks").into(), self.now());
        let claim = Claim::new(made, ran, read, shards.to_vec()).unwrap();
        let ahead = Ahead::new((txn, home(), UNTIL), claim.at_turn(turn), place).unwrap();
        Command::Ahead(Box::new(ahead))
    }

    /// Has both shards prepare `call`, the second once it is shown that the first
    /// did.
    fn prepares(&mut self, call: &Call, of: Of) {
        let parts = [0, 1].map(|place| self.part(place, call, of));
        let first = self.tells(0, &parts[0], &[]);
        assert!(super::is_prepared(&first), "{first:?}");
        let shown = self.standing(0, of.0);
        let second = self.tells(1, &parts[1], &[shown]);
        assert!(super::is_prepared(&second), "{second:?}");
    }

    /// Tells the first shard to commit `txn`, and shows it where the other stands.
    fn commits(&mut self, txn: TxnId) -> Settled {
        let commit = Decision::Commit(Moments::past(self.now()));
        let shown = self.standing(1, txn);
        self.tells(0, &decide(txn, commit), &[shown])
    }

    fn aborts(&mut self, txn: TxnId) -> Settled {
        self.tells(0, &decide(txn, Decision::Abort), &[])
    }

    /// Both shards commit `txn`.
    fn is_done(&mut self, txn: TxnId) {
        let at = decided(&self.commits(txn));
        let shown = self.standing(0, txn);
        let told = decide(txn, Decision::Committed(at.moment()));
        let _at = decided(&self.tells(1, &told, &[shown]));
        let _empty = self.block(0, Vec::new());
        assert_eq!(handlers(&self.sides[0]), [], "it ran");
        assert!(held(&self.sides[1], SAID).is_some());
    }

    /// What the members of the first shard are to ask for.
    fn questions(&self) -> Vec<Question> {
        let asked = |node| seated(node, |sitting| self.sides[0].requests(sitting));
        let all = (1..=4).flat_map(asked).map(|(question, _, _)| question);
        let mut all: Vec<_> = all.collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Has enough members say that what is asked for was answered.
    fn answered(&mut self) {
        let questions = self.questions();
        let [question] = questions.as_slice() else {
            panic!("{questions:?}");
        };
        let answer = given(question, Ok(Response::new(200, Vec::new(), Vec::new())));
        let orders = [1, 2].map(|node| {
            let signature = key(node).sign(&statement(&answer, DOMAIN));
            let by = Endorsement::new(NodeId::new(node), signature);
            Order::Answer(answer.clone(), by).encode()
        });
        let settled = self.block(0, orders.to_vec());
        assert_eq!(settled, [Settled::Answered, Settled::Answered]);
        let _next = self.block(0, Vec::new());
        assert_eq!(self.questions(), []);
    }

    /// The first turn of `call` is held, and paid for.
    fn paid(steps: &str) -> (Self, Call) {
        let (mut pair, call) = Self::of(steps);
        pair.prepares(&call, (TXN, 0));
        assert_eq!(pair.commits(TXN), Settled::Awaiting);
        pair.answered();
        let answered = handler(&pair.sides[0]).into_call();
        assert_eq!(answered.clone().unanswered(), call);
        (pair, answered)
    }

    fn is_held(&self, txn: TxnId) -> bool {
        self.sides[0].kv().prepared(txn).is_some()
    }
}

fn home() -> Primary {
    Primary::new(SpaceId::DEFAULT, COUNT)
}

fn decide(txn: TxnId, decision: Decision) -> Command {
    Command::Decide(Decide::new(txn, home(), UNTIL, decision))
}

fn aborted(why: Abort) -> Settled {
    Settled::Applied(Applied::Data(Outcome::Aborted(why)))
}

fn in_the_way() -> Settled {
    aborted(Abort::Held {
        by: TXN,
        primary: home(),
        deadline: UNTIL,
    })
}

#[test]
fn a_call_across_shards_pays_only_once_both_hold_it() {
    let (mut pair, call) = Pair::of(PAYS);
    let first = pair.part(0, &call, (TXN, 0));
    let _prepared = pair.tells(0, &first, &[]);
    let early = decide(TXN, Decision::Commit(Moments::past(pair.now())));
    assert!(
        matches!(
            pair.tells(0, &early, &[]),
            Settled::Ungrounded(Ungrounded::Unprepared(_))
        ),
        "nobody showed what the other holds"
    );
    assert_eq!(pair.questions(), []);
    let second = pair.part(1, &call, (TXN, 0));
    let shown = pair.standing(0, TXN);
    assert!(
        !super::is_prepared(&pair.tells(1, &second, &[shown])),
        "as it ran at another moment"
    );
}

#[test]
fn a_call_across_shards_commits_with_the_answer() {
    let (mut pair, call) = Pair::of(PAYS);
    pair.prepares(&call, (TXN, 0));
    assert_eq!(pair.commits(TXN), Settled::Awaiting);
    assert_eq!(pair.questions().len(), 1);
    assert_eq!(handlers(&pair.sides[0]), [], "nobody runs it meanwhile");
    assert_eq!(pair.commits(TXN), aborted(Abort::Crowded), "told twice");
    pair.at = 6_000;
    assert_eq!(pair.aborts(TXN), in_the_way(), "however late");
    pair.answered();
    assert_eq!(held(&pair.sides[0], COUNT), None, "it wrote nothing yet");
    let answered = handler(&pair.sides[0]).into_call();
    pair.prepares(&answered, (TXN, 1));
    pair.is_done(TXN);
}

/// Whoever had the call asked is told to go on.
#[test]
fn who_told_a_shard_to_pay_hears_of_the_answer() {
    let (mut pair, call) = Pair::of(PAYS);
    pair.prepares(&call, (TXN, 0));
    let commit = Decision::Commit(Moments::past(pair.now()));
    let (told, shown) = (decide(TXN, commit), pair.standing(1, TXN));
    let order = pair.order(0, &told, &[shown]);
    assert_eq!(pair.block(0, vec![order.clone()]), [Settled::Awaiting]);
    pair.answered();
    let again = pair.block(0, vec![order]).remove(0);
    assert!(
        format!("{again:?}").contains("Answered"),
        "its receipt: {again:?}"
    );
    // So is one who tells it once more.
    assert_eq!(pair.commits(TXN), aborted(Abort::Answered));
    assert_eq!(pair.questions(), [], "it pays once");
}

#[test]
fn what_can_be_asked_again_holds_nothing_across_shards() {
    let (mut pair, call) = Pair::of("write count, read said, look, write said");
    pair.prepares(&call, (TXN, 0));
    assert_eq!(pair.commits(TXN), Settled::Awaiting);
    assert!(!pair.is_held(TXN));
    let other = TxnId::new(8);
    let part = pair.part(0, &call, (other, 0));
    let crowded = aborted(Abort::Crowded);
    assert_eq!(pair.tells(0, &part, &[]), crowded, "it asks already");
    pair.answered();

    // The other shard hears that the first transaction came to nothing.
    let shown = pair.standing(0, TXN);
    let _aborted = pair.tells(1, &decide(TXN, Decision::Abort), &[shown]);
    let answered = handler(&pair.sides[0]).into_call();
    pair.prepares(&answered, (other, 0));
    pair.is_done(other);
}

/// Two calls that hold what the other wants would wait for each other for good.
#[test]
fn a_while_after_an_answer_the_keys_are_let_go_of_and_the_answer_is_kept() {
    let (mut pair, answered) = Pair::paid(PAYS);
    let came = pair.at;
    assert_eq!(pair.aborts(TXN), in_the_way());
    let another = pair.part(0, &answered, (TxnId::new(8), 0));
    let Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Held { by, deadline, .. }))) =
        pair.tells(0, &another, &[])
    else {
        panic!("another transaction of the same call took its place");
    };
    let until = Deadline::from_millis(came).after(Duration::from_secs(10));
    assert!(by == TXN && deadline <= until, "{by:?} until {deadline:?}");
    // The answer came one before, and each look is one later.
    pair.at = came.checked_add(9_997).unwrap();
    assert_eq!(pair.aborts(TXN), in_the_way());
    assert_eq!(pair.at, came.checked_add(9_998).unwrap());
    assert_eq!(pair.aborts(TXN), aborted(Abort::RolledBack(TXN)));
    let shown = pair.standing(0, TXN);
    let _aborted = pair.tells(1, &decide(TXN, Decision::Abort), &[shown]);
    let other = TxnId::new(8);
    let plain = pair.part(0, &answered.clone().unanswered(), (other, 0));
    let again = pair.tells(0, &plain, &[]);
    assert!(
        matches!(again, Settled::Disallowed(_)),
        "it would pay again: {again:?}"
    );
    pair.prepares(&answered, (other, 0));
    pair.is_done(other);
}

/// Who makes a call across shards is trusted by none of them.
#[test]
fn nobody_makes_up_an_answer_or_a_turn() {
    let (mut pair, answered) = Pair::paid(PAYS);
    let other = TxnId::new(8);
    let (made_up, _) = Pair::paid("write count, read said, pay b, write said");
    let other_s = handler(&made_up.sides[0]).into_call();
    let lie = answered.clone().hearing(other_s.answers().unwrap().clone());
    let refused = pair.tells(0, &pair.part(0, &lie, (TXN, 1)), &[]);
    assert!(matches!(refused, Settled::Disallowed(_)), "{refused:?}");

    // Another call, which would take the place of this one's part.
    let prefixes = vec![b"count".to_vec(), b"said".to_vec()];
    let args = vec![b"write count".to_vec()];
    let call = Call::app(shop(), b"steps".to_vec(), prefixes, args);
    for (made, txn) in [(&call, TXN), (&answered, other)] {
        let part = pair.part(0, made, (txn, 1));
        let unfounded = aborted(Abort::Unfounded(txn));
        assert_eq!(pair.tells(0, &part, &[]), unfounded, "of no such turn");
    }

    // The other shard takes a turn only as the first shows that it did.
    let unheard = Settled::Ungrounded(Ungrounded::Unheard);
    let holds = pair.sides[1].kv().prepared(TXN).cloned();
    for made in [&call, &answered] {
        let part = pair.part(1, made, (TXN, 1));
        assert_eq!(pair.tells(1, &part, &[]), unheard);
        let shown = pair.standing(0, TXN);
        assert_eq!(
            pair.tells(1, &part, &[shown]),
            aborted(Abort::Unfounded(TXN))
        );
        assert_eq!(pair.sides[1].kv().prepared(TXN), holds.as_ref());
    }
    assert!(pair.is_held(TXN));
}

/// A call whose first keys are all here runs here alone, until it turns out that
/// it asks for something elsewhere.
#[test]
fn a_call_that_paid_goes_on_across_shards_with_the_answer() {
    let (mut pair, call) = Pair::reaching(&["count"], "write count, pay, far said");
    let order = pair.order(0, &Command::Call(call.clone()), &[]);
    assert_eq!(pair.block(0, vec![order.clone()]), [Settled::Awaiting]);
    pair.answered();
    let again = pair.block(0, vec![order]).remove(0);
    assert!(format!("{again:?}").contains("Ungraphed"), "{again:?}");
    let answered = handler(&pair.sides[0]).into_call();
    assert!(answered.answers().is_some());
    assert_eq!(answered.clone().unanswered(), call);
    pair.prepares(&answered, (TXN, 0));
    let _at = decided(&pair.commits(TXN));
    assert!(held(&pair.sides[0], COUNT).is_some());
}

/// Nobody made it but the shard, which refuses it where no call runs across shards.
#[test]
fn a_message_that_paid_goes_on_across_shards_if_any_call_does() {
    let sets = "message|write count, pay, far said|write count9|count";
    let sets = Call::app(
        shop(),
        b"sets".to_vec(),
        vec![b"count".to_vec()],
        vec![sets.into()],
    );
    for (terms, goes_on) in [(proving(), true), (Terms::first(), false)] {
        let mut pair = Pair::on(&terms);
        let order = pair.order(0, &Command::Call(sets.clone()), &[]);
        let _sent = pair.block(0, vec![order]);
        let _next = pair.block(0, Vec::new());
        pair.answered();
        let here = &pair.sides[0];
        let owed = handlers(here).pop().map(Handler::into_call);
        let answered = owed.filter(|call| call.answers().is_some());
        assert_eq!(answered.is_some(), goes_on, "{answered:?}");
        assert_eq!(here.kv().outbox().count() == 0, !goes_on);
        if let Some(answered) = answered {
            pair.prepares(&answered, (TXN, 0));
            let _at = decided(&pair.commits(TXN));
        }
    }
}

/// What makes the call signs it anew, and need not know that it was answered.
#[test]
fn a_call_that_a_daemon_makes_again_goes_on_with_the_answer() {
    let (mut pair, _) = Pair::reaching(&["count"], "write count");
    let bot: DaemonName = "bot".parse().unwrap();
    let principal = Principal::of(&caller().verifying_key());
    let daemons = format!("bot={principal}").parse().unwrap();
    let lets_in = Command::Install(Install::Daemons(daemons));
    let order = pair.order(0, &lets_in, &[]);
    let _let_in = pair.block(0, vec![order]);
    let does = |steps: &str| {
        let number = DaemonCall::new(bot.clone(), DaemonTurn::new(1, 1, 1), [1; 32]);
        let args = vec![steps.into()];
        Call::app(shop(), b"steps".to_vec(), vec![b"count".to_vec()], args)
            .from_daemon(bot.clone(), Some(number))
    };
    let call = does("write count, pay, far said");
    let makes = |pair: &mut Pair| {
        let order = pair.order(0, &Command::Call(call.clone()), &[]);
        pair.block(0, vec![order.clone()]).remove(0)
    };
    assert_eq!(pair.sides[0].recalled(&call), None, "nothing came yet");
    assert_eq!(makes(&mut pair), Settled::Awaiting);
    pair.answered();
    let recalled = pair.sides[0].recalled(&call).unwrap();
    assert!(recalled.answers().is_some());
    assert_eq!(recalled.unanswered(), call);
    assert_eq!(pair.sides[0].recalled(&does("pay")), None, "it is another");

    let again = makes(&mut pair);
    assert!(format!("{again:?}").contains("Ungraphed"), "{again:?}");
    assert_eq!(pair.questions(), [], "it pays once");
}

/// Nobody would know that it is the one that paid, as it is made again.
#[test]
fn a_call_that_may_run_twice_ends_where_it_would_pay_again() {
    let (mut pair, call) = Pair::reaching(&["count"], "write count, pay, far said");
    let twice = Call::app(
        shop(),
        b"steps".to_vec(),
        call.keys().to_vec(),
        call.args().to_vec(),
    );
    let order = pair.order(0, &Command::Call(twice), &[]);
    assert_eq!(pair.block(0, vec![order.clone()]), [Settled::Awaiting]);
    pair.answered();
    let again = pair.block(0, vec![order]).remove(0);
    assert!(format!("{again:?}").contains("Wanting"), "{again:?}");
}

/// A call that waits is in the way of no other that touches other keys.
#[test]
fn a_call_that_waits_is_in_the_way_of_no_other() {
    let (mut pair, call) = Pair::of(PAYS);
    let other = pair.pledged(
        (
            &["count", "said"],
            "write count2, read said2, pay b, write said2",
        ),
        2,
    );
    pair.prepares(&call, (TXN, 0));
    let last = TxnId::new(8);
    pair.prepares(&other, (last, 0));
    assert_eq!(pair.commits(TXN), Settled::Awaiting);
    assert_eq!(pair.commits(last), Settled::Awaiting);
    let idle = TxnId::new(9);
    let third = pair.pledged((&["count", "said"], "write count3"), 3);
    let part = pair.part(0, &third, (idle, 0));
    assert!(super::is_prepared(&pair.tells(0, &part, &[])));
    assert_eq!(pair.aborts(idle), aborted(Abort::RolledBack(idle)));
}

/// The half minute is from when it first asked, however many turns it takes.
#[test]
fn a_call_across_shards_asks_for_nothing_past_half_a_minute() {
    for (at, comes_to) in [
        (30_000, Settled::Awaiting),
        (31_100, aborted(Abort::Wanting)),
    ] {
        let (mut pair, answered) = Pair::paid("write count, read said, pay, tip, write said");
        pair.at = at;
        pair.prepares(&answered, (TXN, 1));
        assert_eq!(pair.commits(TXN), comes_to, "{at}");
    }
}
