//! Calls of an app that await the answers to requests to the web.

use std::collections::BTreeSet;

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_crypto::Principal;
use oleaph_shard::{Applied, Epoch as ShardEpoch, ShardId, ShardState, Split};
use oleaph_storage::{
    Abort, Ahead, Call, Claim, Command, Deadline, Decide, Decision, Digest, Graphing as _, Install,
    Interpreted, Mailed, Moments, Outcome, Primary, Response, Scout, SpaceId, Span, TxnId, Version,
};

use crate::checkpoint::ChunkHash;
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, caller, committee, ingress, key, order, vouchers};
use crate::order::{Ingress, Order};
use crate::replica::ledger::parted::part;
use crate::replica::ledger::runs::Finishes as _;
use crate::replica::receipts::{Lookup, Receipt};
use crate::replica::rules::apps::Apps;
use crate::replica::rules::fixture::{
    called, controlled, installed, said, seated, shop, with_value,
};
use crate::replica::{Ledger, Question, Settled, given, statement};
use crate::view::Time;

/// How long after it is made the ingress of a call expires, in milliseconds.
const LIFETIME: u64 = 60_000;

/// The ingress of `command`, made at the moment `at`, in milliseconds.
fn made(at: u64, nonce: u8, command: Command) -> Ingress {
    let expiry = Deadline::from_millis(at.checked_add(LIFETIME).unwrap());
    let command = command.encode().unwrap();
    ingress(expiry.nanos(), nonce, command.payload().to_vec())
}

/// A ledger with the app, and how many calls were made.
struct Till {
    ledger: Ledger,
    made: u8,
}

impl Till {
    fn new() -> Self {
        let ledger = installed().dealt(&vouchers());
        Self { ledger, made: 9 }
    }

    /// What becomes of `orders` in the next block, decided at the moment `at`, in
    /// milliseconds.
    fn block(&mut self, at: u64, orders: Vec<Vec<u8>>) -> Vec<Settled> {
        let time = Time::at(Deadline::from_millis(at));
        self.ledger.apply(&Tick::at(time, orders), &vouchers())
    }

    /// The same, of a height that has a random value, all of whose bytes are
    /// `picks`.
    fn draws(&mut self, at: u64, mut orders: Vec<Vec<u8>>, picks: u8) -> Vec<Settled> {
        orders.push(Order::Ask.encode());
        let tick = Tick::at(Time::at(Deadline::from_millis(at)), orders);
        with_value(&mut self.ledger, &tick, picks)
    }

    /// Where what is awaited was asked.
    fn urls(&self) -> Vec<String> {
        let asked = |node| seated(node, |sitting| self.ledger.requests(sitting));
        let all = (1..=4).flat_map(asked);
        let all: BTreeSet<_> = all
            .map(|(_, request, _)| request.url().to_owned())
            .collect();
        all.into_iter().collect()
    }

    /// A block at `at` that holds nothing.
    fn pass(&mut self, at: u64) {
        assert_eq!(self.block(at, Vec::new()), []);
    }

    /// The ingress of a call, made at `at`, that does `steps`.
    fn call(&mut self, at: u64, steps: &str) -> Ingress {
        self.made = self.made.checked_add(1).unwrap();
        made(at, self.made, called("steps", steps))
    }

    /// Makes calls at `at`, each of which does its `steps`.
    fn calls<const N: usize>(&mut self, at: u64, steps: [&str; N]) -> [Ingress; N] {
        let calls = steps.map(|steps| self.call(at, steps));
        let _settled = self.block(at, calls.iter().map(order).collect());
        calls
    }

    /// What is awaited, as the members are to send it.
    fn questions(&self) -> Vec<Question> {
        let asked = |node| seated(node, |sitting| self.ledger.requests(sitting));
        let all = (1..=4).flat_map(asked).map(|(question, _, _)| question);
        let mut all: Vec<_> = all.collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Has the members 1 and 2 say at `at` that `question` was answered alike.
    fn answer(&mut self, at: u64, question: &Question) -> Vec<Settled> {
        let answer = given(question, Ok(Response::new(200, Vec::new(), Vec::new())));
        let orders = [1, 2].map(|node| {
            let signature = key(node).sign(&statement(&answer, DOMAIN));
            let by = Endorsement::new(NodeId::new(node), signature);
            Order::Answer(answer.clone(), by).encode()
        });
        self.block(at, orders.to_vec())
    }

    /// Has all that is awaited answered at `at`.
    fn answer_all(&mut self, at: u64) {
        for question in self.questions() {
            let settled = self.answer(at, &question);
            assert_eq!(settled, [Settled::Answered, Settled::Answered]);
        }
    }

    /// What `call` came to, if it is done.
    fn came(&self, call: &Ingress) -> Option<Result<String, Abort>> {
        match self.ledger.lookup(call) {
            Lookup::Settled(Receipt::Data(Outcome::Called {
                reply: Interpreted::Replied(said),
                ..
            })) => Some(Ok(String::from_utf8(said).unwrap())),
            Lookup::Settled(Receipt::Data(Outcome::Aborted(abort))) => Some(Err(abort)),
            Lookup::Pending => None,
            other @ (Lookup::Settled(_) | _) => panic!("{other:?}"),
        }
    }

    fn says(&self, call: &Ingress) -> Option<String> {
        self.came(call).map(Result::unwrap)
    }

    fn holds(&self, name: &str) -> bool {
        let key = format!("app/shop/{name}");
        self.ledger.kv().get(key.as_bytes()).unwrap().is_some()
    }

    /// The only request that is awaited.
    fn question(&self) -> Question {
        let questions = self.questions();
        let [question] = questions.as_slice() else {
            panic!("{questions:?}");
        };
        question.clone()
    }

    /// How much its app waits for.
    fn outbox(&self) -> usize {
        self.ledger.kv().outbox().count()
    }

    /// One that starts from what it holds.
    fn resumed(&self) -> Self {
        let stored = self.ledger.encoded().stored(self.ledger.height());
        let anew = controlled(Ledger::new(ShardState::default()));
        let ledger = anew.resume(stored).unwrap();
        assert_eq!(ledger.apps.unfinished(), self.ledger.apps.unfinished());
        Self {
            ledger,
            made: self.made,
        }
    }

    /// How many vertices its shard has.
    fn drawn(&self) -> usize {
        let mut graph = self.ledger.reading().sketch();
        graph.list(None).unwrap().unwrap().len()
    }

    /// What the last height logged.
    fn warned(&mut self) -> Vec<String> {
        let logged = self.ledger.take_logged();
        logged.iter().flat_map(|one| said(one.entry())).collect()
    }

    /// That it is done with all, having written what is in `names`.
    fn rests(&self, names: &[&str]) {
        for name in names {
            assert!(self.holds(name), "{name}");
        }
        assert_eq!(self.outbox(), 0);
        assert!(self.ledger.errand(&committee()).is_none());
    }
}

/// What a call says that went through all its steps.
fn done() -> String {
    "done".to_owned()
}

#[test]
fn a_call_runs_again_with_what_enough_members_were_answered() {
    let mut till = Till::new();
    let call = till.call(1000, "free seat, write seat, pay");
    let settled = till.block(1000, vec![order(&call)]);
    assert_eq!(settled, [Settled::Awaiting]);
    assert!(!till.holds("seat"), "it changed nothing yet");
    assert_eq!(till.came(&call), None);
    let questions = till.questions();
    let [question] = questions.as_slice() else {
        panic!("{questions:?}");
    };
    // The same again is no other call.
    assert_eq!(till.block(1001, vec![order(&call)]), [Settled::Awaiting]);
    assert_eq!(till.questions(), questions);
    let _answered = till.answer(1100, question);
    assert_eq!((till.says(&call), till.holds("seat")), (Some(done()), true));
    assert!(till.questions().is_empty());
    assert!(till.ledger.errand(&committee()).is_none());
}

#[test]
fn a_call_that_asked_draws_the_same_however_often_it_runs() {
    let mut till = Till::new();
    let call = till.call(1000, "pay, bet a, bet b");
    let _asks = till.block(1000, vec![order(&call)]);
    let urls = ["https://example.com/", "https://example.com/a7"];
    assert_eq!(till.urls(), urls.get(..1).unwrap(), "it drew nothing yet");
    till.answer_all(1100);
    assert_eq!(till.urls(), [""; 0], "its height has no value");
    assert_eq!(till.came(&call), None);
    assert_eq!(till.ledger.take_undrawn().len(), 1);

    let _drawn = till.draws(1200, Vec::new(), 7);
    assert_eq!(till.urls(), urls.get(1..).unwrap());
    let question = till.question();
    let mut till = till.resumed();
    let _answered = till.answer(1300, &question);
    assert_eq!(till.urls(), ["https://example.com/b7"], "as it began");
    till.answer_all(1400);
    assert_eq!(till.says(&call), Some(done()));
}

#[test]
fn a_call_has_a_number_of_its_own_and_keeps_it_however_often_it_runs() {
    let mut till = Till::new();
    let calls = till.calls(1000, ["deal", "deal"]);
    assert_eq!(till.urls().len(), 2, "though they are alike");
    till.answer_all(1100);
    for call in &calls {
        assert_eq!(till.says(call), Some(done()), "it asked the same");
    }
}

#[test]
fn a_call_that_asked_nothing_yet_is_to_be_made_again_where_there_is_no_value() {
    let mut till = Till::new();
    let [call] = till.calls(1000, ["bet a"]);
    assert_eq!(till.came(&call), Some(Err(Abort::Undrawn)));
    assert_eq!(till.ledger.take_undrawn().len(), 1);
    // One that waits draws of the height where it goes on: until then, everybody
    // would know of what.
    let _pays = till.calls(1100, ["write seat, pay"]);
    let waits = till.call(1200, "free seat, write other, bet b");
    let _waits = till.draws(1200, vec![order(&waits)], 1);
    assert_eq!(till.urls(), ["https://example.com/"]);
    till.pass(40_000);
    assert_eq!(till.came(&waits), Some(Err(Abort::Undrawn)));
}

//= docs/apps.md#await-the-answer
//# no other call writes a key that this one read or wrote, and none that may
//# write reads a key that this one wrote
#[test]
fn of_those_that_want_one_seat_one_pays() {
    let mut till = Till::new();
    let calls = till.calls(1000, ["free seat, write seat, pay"; 3]);
    assert_eq!(till.questions().len(), 1, "one pays");
    till.answer_all(1100);
    let said = calls.each_ref().map(|call| till.says(call).unwrap());
    assert_eq!(said, ["done", "taken", "taken"]);
    assert!(till.questions().is_empty());
}

#[test]
fn calls_that_share_only_what_they_read_pay_side_by_side() {
    let mut till = Till::new();
    let steps = ["read price, write a, pay", "read price, write b, pay"];
    let calls = till.calls(1000, steps);
    assert_eq!(till.questions().len(), 2);
    till.answer_all(1100);
    assert!(calls.iter().all(|call| till.says(call) == Some(done())));
}

#[test]
fn what_writes_waits_for_one_that_paid_and_what_only_reads_does_not() {
    let mut till = Till::new();
    let [pays] = till.calls(1000, ["read price, write seat, pay"]);
    let steps = [
        "write price",
        "read seat, write other",
        "read seat",
        "write other",
    ];
    let others = till.calls(1001, steps);
    let said = others.each_ref().map(|call| till.says(call));
    assert_eq!(said, [None, None, Some(done()), Some(done())]);
    till.answer_all(1100);
    for call in others.iter().chain([&pays]) {
        assert_eq!(till.says(call), Some(done()));
    }
}

#[test]
fn one_that_only_asks_holds_nothing() {
    let mut till = Till::new();
    let calls = till.calls(1000, ["write seat, look", "write seat"]);
    let said = calls.each_ref().map(|call| till.says(call));
    assert_eq!(said, [None, Some(done())]);
    till.answer_all(1100);
    assert_eq!(till.says(&calls[0]), Some(done()));
}

#[test]
fn of_two_that_paid_and_want_what_the_other_holds_one_goes_on() {
    let mut till = Till::new();
    let steps = ["write a, pay, write b, tip", "write b, pay, write a, tip"];
    let calls = till.calls(1000, steps);
    assert_eq!(till.questions().len(), 2);
    for at in [1100, 1200, 1300] {
        till.answer_all(at);
    }
    assert!(calls.iter().all(|call| till.says(call) == Some(done())));
}

//= docs/apps.md#await-the-answer
//# A call sends at most 16 requests, and waits at most 30 seconds in all.
#[test]
fn a_call_takes_no_longer_than_half_a_minute() {
    let mut till = Till::new();
    let [tips] = till.calls(1000, ["write c, pay, tip"]);
    till.answer_all(1000);
    let [looks, pays] = till.calls(1000, ["write a, look", "write b, pay"]);
    let [as_long] = till.calls(1000, ["write c"]);
    let [waits] = till.calls(1001, ["write c"]);
    till.pass(30_999);
    assert_eq!(till.came(&looks), None);
    let errand = till.ledger.errand(&committee()).unwrap();
    assert_eq!(errand.millis(), 31_000);
    till.pass(31_000);
    for call in [&looks, &pays, &tips] {
        assert_eq!(till.says(call).as_deref(), Some("TimedOut"));
    }
    assert_eq!(till.came(&as_long), Some(Err(Abort::Crowded)));
    till.pass(31_001);
    assert_eq!(till.says(&waits), Some(done()), "nobody is in its way");
    assert!(till.questions().is_empty());
}

#[test]
fn a_call_is_done_before_its_ingress_expires() {
    let mut till = Till::new();
    let call = till.call(0, "pay");
    let _made = till.block(50_000, vec![order(&call)]);
    till.pass(54_999);
    assert_eq!(till.came(&call), None);
    till.pass(55_000);
    assert_eq!(till.says(&call).as_deref(), Some("TimedOut"));
}

#[test]
fn one_that_asks_again_past_its_time_ends() {
    let mut till = Till::new();
    // Each answer is one more step, and the last has no time left.
    let [call] = till.calls(1000, ["look a, look b, look c, look d, look e"]);
    for at in [8000, 15_000, 22_000, 29_000] {
        assert_eq!(till.came(&call), None);
        till.answer_all(at);
    }
    till.pass(31_000);
    assert_eq!(till.says(&call).as_deref(), Some("TimedOut"));
}

#[test]
fn a_ledger_resumes_with_the_calls_that_are_not_done() {
    let mut till = Till::new();
    let steps = ["write a, pay", "write b, pay, tip", "write a", "look"];
    let calls = till.calls(1000, steps);
    let questions = till.questions();
    let _paid = till.answer(1050, &questions[1]);
    let mut other = till.resumed();
    assert_eq!(other.questions(), till.questions());
    for each in [&mut till, &mut other] {
        for at in [1100, 1200] {
            each.answer_all(at);
        }
        assert!(calls.iter().all(|call| each.says(call) == Some(done())));
    }
    assert_eq!(other.ledger.kv().version(), till.ledger.kv().version());
}

#[test]
fn a_shard_holds_only_so_many_calls() {
    let mut till = Till::new();
    let mut came = Vec::new();
    for at in 1000..1005 {
        // The nonces of one moment are few, and it makes the ingress another's.
        let calls: Vec<_> = (0..240_u8)
            .map(|nonce| made(at, nonce, called("steps", "look")))
            .collect();
        came.extend(till.block(at, calls.iter().map(order).collect()));
    }
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    let other = came
        .iter()
        .find(|settled| !matches!(settled, Settled::Awaiting));
    assert_eq!(other, Some(&crowded));
    let refused = came.iter().filter(|settled| **settled == crowded).count();
    let halted = came.iter().filter(|settled| **settled == Settled::Awaiting);
    assert_eq!((halted.count(), refused), (1024, 5 * 240 - 1024));
    // Nor is there room for one that pays.
    let pays = till.call(1010, "write seat, pay");
    assert_eq!(till.block(1010, vec![order(&pays)]), [crowded]);
}

#[test]
fn the_shard_that_gave_their_keys_away_says_so_of_its_calls() {
    let mut till = Till::new();
    let at = |prefix: &str, steps: &str| Command::Call(among(prefix, steps));
    let stays = made(1000, 1, at("a", "write a, pay"));
    let asked = made(1000, 2, at("z", "write z, pay"));
    let waits = made(1000, 3, at("z", "write z, pay"));
    let settled = till.block(1000, [&stays, &asked, &waits].map(order).to_vec());
    assert_eq!(settled, [const { Settled::Awaiting }; 3]);
    let split = Split::new("app/shop/m", ShardId::new(2), ShardEpoch::ZERO);
    let ledger = &mut till.ledger;
    let parted = part(&mut ledger.state, &mut ledger.touched, &split);
    assert!(parted.unwrap().is_some());
    ledger.go_astray().unwrap();
    assert_eq!(till.came(&asked), Some(Err(Abort::Wanting)), "once only");
    let here = till.ledger.state().shard().clone();
    let elsewhere = Lookup::Settled(Receipt::Misrouted(here));
    assert_eq!(till.ledger.lookup(&waits), elsewhere);
    assert_eq!(till.came(&stays), None);
    till.answer_all(1100);
    assert_eq!(till.came(&stays), Some(Ok(done())));
}

#[test]
fn a_call_that_changes_the_graph_may_pay_too() {
    let mut till = Till::new();
    let grants = Command::Install(Install::Grants {
        app: shop(),
        grants: "write-graph".parse().unwrap(),
    });
    let _granted = till.block(999, vec![order(&made(999, 1, grants))]);
    let steps = ["free seat, write seat, draw, pay"; 2];
    let calls = till.calls(1000, steps);
    assert_eq!(till.questions().len(), 1, "the other waits");
    assert_eq!(till.drawn(), 0, "it changed nothing yet");
    till.answer_all(1100);
    let taken = "taken".to_owned();
    assert_eq!(
        calls.map(|call| till.says(&call)),
        [Some(done()), Some(taken)]
    );
    assert_eq!(till.drawn(), 1);
}

#[test]
fn an_app_that_writes_only_once_it_paid_is_warned() {
    let mut till = Till::new();
    let line = "sofa was written only after a request that cannot be taken back was sent. Two \
                calls at once may both send theirs. Write it before the request, and the second \
                waits for the first";
    let _paid = till.calls(1000, ["write seat, pay"]);
    till.answer_all(1100);
    assert_eq!(till.warned(), [""; 0]);
    let [late] = till.calls(1200, ["free sofa, pay, write sofa"]);
    till.answer_all(1300);
    assert_eq!(till.says(&late), Some(done()));
    assert_eq!(till.warned(), [line]);
}

/// A till whose app was to do `steps` once something came, as `sets` has it, and
/// that came at 1,001.
fn set(steps: &str) -> Till {
    let mut till = Till::new();
    let call = made(1000, 1, called("sets", steps));
    let settled = till.block(1000, vec![order(&call)]);
    assert!(
        matches!(
            settled.as_slice(),
            [Settled::Applied(Applied::Data(Outcome::Called { .. }))]
        ),
        "{settled:?}"
    );
    till.pass(1001);
    till
}

//= docs/apps.md#await-the-answer
//# In a `bft` space a task, a message and the answer to another request can
//# wait too, but only as long as the call keeps to the keys of one shard.
#[test]
fn what_hears_of_a_timer_may_pay() {
    let mut till = set("timer|free seat, write seat, pay");
    let question = till.question();
    // It is not fired again while it waits.
    till.pass(1002);
    assert_eq!((till.question(), till.outbox()), (question.clone(), 1));
    assert!(!till.holds("seat"));
    let mut till = till.resumed();
    let _paid = till.answer(1100, &question);
    till.rests(&["seat"]);
}

//= docs/apps.md#await-the-answer
//# In a `bft` space a task, a message and the answer to another request can
//# wait too, but only as long as the call keeps to the keys of one shard.
#[test]
fn what_hears_of_an_answer_may_ask_more() {
    let mut till = set("web|write seat, pay");
    let first = till.question();
    let _came = till.answer(1100, &first);
    let second = till.question();
    assert_ne!(first, second);
    assert!(!till.holds("seat"));
    till.answer_all(1200);
    till.rests(&["seat"]);
}

//= docs/apps.md#await-the-answer
//# In a `bft` space a task, a message and the answer to another request can
//# wait too, but only as long as the call keeps to the keys of one shard.
#[test]
fn what_gets_a_message_may_pay_and_so_may_what_hears_the_reply() {
    let mut till = set("message|write got, pay|write told, tip");
    let pays = till.question();
    till.pass(1002);
    assert_eq!((till.question(), till.holds("got")), (pays.clone(), false));
    let mut till = till.resumed();
    let _paid = till.answer(1100, &pays);
    assert_eq!((till.holds("got"), till.holds("told")), (true, false));
    let tips = till.question();
    assert_ne!(pays, tips);
    let _tipped = till.answer(1200, &tips);
    till.rests(&["told"]);
}

#[test]
fn what_hears_of_a_mail_that_its_daemon_brings_twice_pays_once() {
    let mut till = Till::new();
    let me = Principal::of(&caller().verifying_key());
    let daemons = format!("bot={me}").parse().unwrap();
    let let_in = made(1000, 1, Command::Install(Install::Daemons(daemons)));
    let sets = made(1000, 2, called("sets", "mail|write seat, pay"));
    let _asked = till.block(1000, vec![order(&let_in), order(&sets)]);
    let id = {
        let (_, sent) = till.ledger.kv().outbox().next().unwrap();
        sent.outcall().mail().unwrap().posted().unwrap().id()
    };
    for nonce in [3, 4] {
        let response = Response::new(200, Vec::new(), Vec::new());
        let mailed = Mailed::new(id, b"app/shop/".to_vec(), Ok(response));
        let brings = made(1100, nonce, Command::Mailed(mailed));
        let _brought = till.block(1100, vec![order(&brings)]);
        assert_eq!(till.questions().len(), 1);
    }
    till.answer_all(1200);
    till.rests(&["seat"]);
}

#[test]
fn two_calls_that_are_alike_ask_by_names_of_their_own() {
    let mut till = Till::new();
    let _pay = till.calls(1000, ["pay", "pay"]);
    let here = ShardId::new(1);
    let names: BTreeSet<_> = till.questions().iter().map(|one| one.name(here)).collect();
    assert_eq!(names.len(), 2);
}

#[test]
fn what_hears_of_a_timer_waits_for_one_that_paid() {
    let mut till = Till::new();
    let [pays] = till.calls(1000, ["write seat, pay"]);
    let call = made(1001, 1, called("sets", "timer|read seat, write other"));
    let _set = till.block(1001, vec![order(&call)]);
    till.pass(1002);
    assert_eq!((till.holds("other"), till.outbox()), (false, 1));
    till.answer_all(1100);
    assert_eq!(till.says(&pays), Some(done()));
    till.rests(&["seat", "other"]);
}

#[test]
fn what_was_sent_is_told_when_it_takes_too_long() {
    let mut till = set("message|write got, pay|write told");
    till.pass(31_001);
    // The app went on without an answer, and so replied.
    till.rests(&["got", "told"]);
}

/// A call that does `steps` with the keys of the app that start with `name`.
fn among(name: &str, steps: &str) -> Call {
    let args = vec![steps.as_bytes().to_vec()];
    Call::app(
        shop(),
        b"steps".to_vec(),
        vec![name.as_bytes().to_vec()],
        args,
    )
}

/// Both steps of a call across shards that writes `name` of the app here.
fn other(name: &str) -> [Command; 2] {
    let call = among(name, &format!("write {name}"));
    let key = format!("app/shop/{name}");
    let primary = || Primary::new(SpaceId::DEFAULT, key.as_str());
    let (id, until) = (TxnId::new(1), Deadline::from_millis(60_000));
    let release = Digest::component(b"asks").into();
    let ran = (release, Deadline::from_millis(1));
    let shards = vec![(Span::FULL.into(), Version::new(1))];
    let claim = Claim::new((SpaceId::DEFAULT, call), ran, Scout::default(), shards).unwrap();
    let ahead = Ahead::new((id, primary(), until), claim, 0).unwrap();
    let decision = Decision::Commit(Moments::since(Deadline::from_millis(1)));
    let decide = Decide::new(id, primary(), until, decision);
    [Command::Ahead(Box::new(ahead)), Command::Decide(decide)]
}

/// Has `till` hold the keys of `prepare` for its transaction at `at`.
fn prepares(till: &mut Till, at: u64, prepare: Command) {
    let settled = till.block(at, vec![order(&made(at, 1, prepare))]);
    let prepared = matches!(
        settled.as_slice(),
        [Settled::Applied(Applied::Data(Outcome::Prepared { .. }))]
    );
    assert!(prepared, "{settled:?}");
}

#[test]
fn one_that_asked_waits_for_a_transaction_that_holds_its_keys() {
    let mut till = Till::new();
    let [looks] = till.calls(1000, ["look, write seat"]);
    let [prepare, decide] = other("seat");
    prepares(&mut till, 1050, prepare);
    till.answer_all(1100);
    for _height in 0..2 {
        assert_eq!(till.came(&looks), None);
        let next = till.ledger.errand(&committee()).unwrap();
        assert_eq!(next, till.ledger.kv().now().next(), "no sooner");
        till = till.resumed();
        till.pass(1150);
    }
    let _decided = till.block(1200, vec![order(&made(1200, 2, decide))]);
    till.pass(1201);
    assert_eq!(till.says(&looks), Some(done()));
}

#[test]
fn one_that_asked_ends_with_its_app() {
    let mut till = Till::new();
    let [looks] = till.calls(1000, ["look, write seat"]);
    let remove = Command::Install(Install::Removal(shop()));
    let _removed = till.block(1050, vec![order(&made(1050, 1, remove))]);
    till.answer_all(1100);
    assert_eq!(till.came(&looks), Some(Err(Abort::Uninstalled)));
}

#[test]
fn what_waited_and_finds_its_keys_held_by_a_transaction_is_told_or_made_again() {
    let mut till = Till::new();
    let pays = made(1000, 1, Command::Call(among("la", "write la, pay")));
    let _paying = till.block(1000, vec![order(&pays)]);
    // The app hears of the message among the keys that it was sent with.
    let args = vec![b"message|read la, write lb|write told|l".to_vec()];
    let keys = vec![b"told".to_vec()];
    let sets = Command::Call(Call::app(shop(), b"sets".to_vec(), keys, args));
    let _set = till.block(1001, vec![order(&made(1001, 1, sets))]);
    let waits = made(1002, 1, Command::Call(among("l", "read la, write lb")));
    let _waiting = till.block(1002, vec![order(&waits)]);
    let [prepare, decide] = other("lb");
    prepares(&mut till, 1003, prepare);
    till.answer_all(1200);
    assert_eq!(till.says(&pays), Some(done()));
    let told = till.came(&waits);
    assert!(
        matches!(told, Some(Err(Abort::Locked { .. }))),
        "its client is to make it again: {told:?}"
    );
    assert_eq!((till.holds("told"), till.outbox()), (false, 1));
    let _decided = till.block(1300, vec![order(&made(1300, 3, decide))]);
    till.pass(1301);
    till.rests(&["lb", "told"]);
}

#[test]
fn what_waited_and_comes_to_nothing_is_told_so() {
    let mut till = Till::new();
    let pays = made(1000, 1, Command::Call(among("la", "write la, pay")));
    let _paying = till.block(1000, vec![order(&pays)]);
    let args = vec![b"message|read la, write other|write told|l".to_vec()];
    let keys = vec![b"told".to_vec()];
    let sets = Command::Call(Call::app(shop(), b"sets".to_vec(), keys, args));
    let _set = till.block(1001, vec![order(&made(1001, 1, sets))]);
    till.pass(1002);
    assert_eq!((till.holds("told"), till.outbox()), (false, 1));
    till.answer_all(1100);
    till.pass(1101);
    // It wrote what it was not sent for.
    assert!(!till.holds("other"));
    till.rests(&["la", "told"]);
}

/// Fills `till` at 1,000 with calls that await an answer.
fn fill(till: &mut Till) {
    for at in 1000..1005 {
        // The nonces of one moment are few.
        let calls = (0..240_u8).map(|nonce| made(at, nonce, called("steps", "look")));
        let orders: Vec<_> = calls.map(|call| order(&call)).collect();
        let _came = till.block(at, orders);
    }
}

#[test]
fn a_message_that_finds_no_room_is_brought_again() {
    let mut till = Till::new();
    fill(&mut till);
    let sets = made(1005, 1, called("sets", "message|write got, pay|write told"));
    let _set = till.block(1005, vec![order(&sets)]);
    till.pass(1006);
    assert_eq!(till.outbox(), 1);
    assert!(!till.holds("told"), "nobody told it of anything");
    till.pass(31_010);
    till.pass(31_011);
    till.answer_all(31_100);
    till.rests(&["got", "told"]);
}

#[test]
fn the_same_ingress_again_asks_nothing() {
    let mut till = Till::new();
    let call = till.call(1000, "look");
    for at in [1000, 1001] {
        let settled = till.block(at, vec![order(&call), order(&call)]);
        assert_eq!(settled, [Settled::Awaiting, Settled::Awaiting]);
        assert_eq!(till.questions().len(), 1);
    }
}

#[test]
fn one_that_paid_waits_for_another_that_awaits_its_answer() {
    let mut till = Till::new();
    let [first] = till.calls(1000, ["write a, pay"]);
    let pays = till.question();
    let [second] = till.calls(1001, ["write b, pay, write a, tip"]);
    let tips = till.questions().into_iter().find(|one| *one != pays);
    let _paid = till.answer(1100, &tips.unwrap());
    assert_eq!(till.questions(), [pays], "it is not to ask for more yet");
    till.answer_all(1200);
    assert_eq!(till.says(&first), Some(done()));
    till.answer_all(1300);
    assert_eq!(till.says(&second), Some(done()));
}

#[test]
fn nobody_hears_of_an_answer_that_no_call_awaits() {
    let mut till = Till::new();
    let _pays = till.calls(1000, ["pay"]);
    let question = till.question();
    till.answer_all(1100);
    till.pass(1150);
    for late in till.answer(1200, &question) {
        let Settled::Disallowed(why) = late else {
            panic!("{late:?}");
        };
        assert_eq!(why.to_string(), "no app awaits the answer");
    }
}

/// The chunks that a store was handed, by their hashes.
#[derive(Default)]
struct Store(Vec<(ChunkHash, Vec<u8>)>);

impl Store {
    /// Has `till` hand over what its shard keeps for its apps, and holds that what
    /// the store has of it then is that.
    fn keeps(&mut self, till: &mut Till) {
        let mut listed = Vec::new();
        let mut hashes = Vec::new();
        for piece in till.ledger.apps.cut(&mut listed).unwrap() {
            let hash = piece.hash();
            hashes.push(hash);
            self.0.extend(piece.into_fresh().map(|bytes| (hash, bytes)));
        }
        let held = |hash: &ChunkHash| {
            let mut all = self.0.iter();
            let found = all.find(|(own, _)| own == hash);
            found.map(|(_, bytes)| bytes.as_slice()).unwrap()
        };
        let mut reader = Reader::new(&listed);
        let again = Apps::decode(&mut reader, &mut hashes.iter().map(held)).unwrap();
        assert_eq!(again.unfinished(), till.ledger.apps.unfinished());
    }
}

#[test]
fn a_checkpoint_has_each_call_as_it_stands() {
    let (mut till, mut store) = (Till::new(), Store::default());
    let [looks] = till.calls(1000, ["look, write a"]);
    store.keeps(&mut till);
    store.keeps(&mut till);
    let [prepare, decide] = other("a");
    prepares(&mut till, 1050, prepare);
    till.answer_all(1100);
    // It waits for the transaction.
    store.keeps(&mut till);
    till.pass(1150);
    store.keeps(&mut till);
    let [pays, tips] = ["write a, pay", "write a, tip"].map(|steps| till.call(1200, steps));
    let orders = [&made(1200, 1, decide), &pays, &tips].map(order);
    let _came = till.block(1200, orders.to_vec());
    store.keeps(&mut till);
    // It waits for the one that paid, and only for that.
    till.pass(1201);
    store.keeps(&mut till);
    let until = till.ledger.errand(&committee()).unwrap();
    assert_eq!(until, Deadline::from_millis(31_000), "it takes too long");
    for at in [1300, 1400, 1500] {
        till.answer_all(at);
        store.keeps(&mut till);
    }
    for call in [&looks, &pays, &tips] {
        assert_eq!(till.says(call), Some(done()));
    }
}
