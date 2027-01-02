//! Calls of apps across two shards, which run them themselves if they are
//! Byzantine fault tolerant, against replicas that apply what they are sent.

mod asking;
mod kept;
mod paying;

use std::collections::VecDeque;
use std::future::pending;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering, Ordering::SeqCst};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_consensus::{Replicated as _, Route};
use oleaph_graph::{Answer, Applied, Change, Vgp};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, Access, Allowance, AppName, Command, Deadline, Decide, Decision, Delivery, Digest,
    Draft, Editions, End, Install, Interpreted, MessageId, Outcalled, Outcome, Outline, Pauses,
    Pledge, Prepare, Primary, Quota, Span, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;
use tokio::time::Instant;

use super::super::{Direct, outrun};
use crate::across::Coordinator;
use crate::remote::tests::{Fake, NOW, with_app};
use crate::remote::{Call, Reply, answer};
use crate::shards::{Error, Shards};

/// Where the second shard starts.
const HALF: &[u8] = b"app/shop/m";

/// What the first shard pledges each call that asks for a value.
const PLEDGE: Pledge = Pledge::new([5; 32], Some(Deadline::from_millis(NOW + 300_000)));

/// Lets `length` go by on the paused clock of a test.
async fn passes(length: Duration) {
    let _elapsed = tokio::time::timeout(length, pending::<()>()).await;
}

/// Two shards with the app installed, `a` at 1 on the first and `z` at 26
/// on the second, which vouch for all they apply.
struct Pair {
    shards: [Fake; 2],
    /// Where the second starts.
    half: Vec<u8>,
    assurance: Assurance,
    /// A call another client makes once the first ran ahead.
    late: Mutex<Option<oleaph_storage::Call>>,
    /// What that one replies.
    told: Mutex<String>,
    /// The commands sent, with the shard of each.
    sent: Mutex<Vec<(ShardId, Command)>>,
    /// The shards sent a part to prepare with proofs.
    shown: Mutex<Vec<ShardId>>,
    /// The shard the client believes to hold the keys, before it learns the
    /// shards afresh: the shard that does, unless set.
    moved: Mutex<Option<Shard>>,
    /// How often a shard was asked to run a call ahead.
    rehearsals: Mutex<usize>,
    next: Mutex<u128>,
    /// What tells the second shard the end of a part it holds, once a
    /// client paused that often.
    ending: Mutex<Option<(usize, Command)>>,
    pauses: Mutex<usize>,
    /// What the client knows that nobody may ask the app.
    paused: Pauses,
    /// How often the first shard still owes too many calls to give another a
    /// value.
    crowd: AtomicUsize,
    /// Whether the shards take no part of a call that was given one.
    bars: Mutex<bool>,
    /// Since when its clock runs, if it does.
    began: Option<Instant>,
    /// What the first shard answers to the next calls it is to run.
    scripted: Mutex<VecDeque<Reply>>,
    /// How many of the next writes apply, and nobody hears that they did.
    unheard: AtomicUsize,
    /// What the first shard has its members ask for calls across both.
    asks: asking::Asks,
}

impl Pair {
    fn new() -> Self {
        Self::halved(HALF, Assurance::Bft)
    }

    /// The two, kept as `assurance` says, the second from `half` on.
    fn halved(half: &[u8], assurance: Assurance) -> Self {
        let spans = [
            Span::new("", End::Before(half.to_vec())),
            Span::new(half, End::Unbounded),
        ];
        let mut ids = [ShardId::FIRST, ShardId::new(2)].into_iter();
        let shards = spans.map(|span| {
            let id = ids.next().unwrap();
            let shard = Shard::new(SpaceId::DEFAULT, id, span.unwrap(), Epoch::new(1));
            let replica = Fake::of(shard, Route::Here);
            replica.tick(NOW);
            let held = replica.shard();
            let entries = [("app/shop/a", "1"), ("app/shop/z", "26")];
            let own = entries
                .iter()
                .filter(|(key, _)| held.keys().contains(key.as_bytes()));
            for &(key, value) in own {
                let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, value)));
            }
            with_app(replica, b"shop")
        });
        Self {
            shards,
            half: half.to_vec(),
            assurance,
            late: Mutex::new(None),
            told: Mutex::new("ok".to_owned()),
            sent: Mutex::new(Vec::new()),
            shown: Mutex::new(Vec::new()),
            moved: Mutex::new(None),
            rehearsals: Mutex::new(0),
            next: Mutex::new(0),
            ending: Mutex::new(None),
            pauses: Mutex::new(0),
            paused: Pauses::NONE,
            crowd: AtomicUsize::new(0),
            bars: Mutex::new(false),
            began: None,
            scripted: Mutex::default(),
            unheard: AtomicUsize::new(0),
            asks: asking::Asks::default(),
        }
    }

    /// What the shard, which trusts no client, answers `command` that it gives a
    /// value, if it is one: the replicas here have no ledger to do so.
    fn gives(&self, command: &Command) -> Option<Reply> {
        let _asks = command.call().filter(|call| call.awaits_draw())?;
        let fewer = |left: usize| left.checked_sub(1);
        let is_crowded = self.crowd.fetch_update(SeqCst, SeqCst, fewer).is_ok();
        Some(Reply::Applied(if is_crowded {
            Outcome::Aborted(Abort::Crowded)
        } else {
            Outcome::Pledged {
                at: Version::ZERO,
                pledge: PLEDGE,
            }
        }))
    }

    /// Whether it takes no part of the call of `command`.
    fn bars(&self, command: &Command) -> bool {
        let is_part = matches!(command, Command::Ahead(ahead) if ahead.call().draw().is_some());
        is_part && *self.bars.lock()
    }

    fn replica(&self, id: ShardId) -> &Fake {
        let [first, second] = &self.shards;
        if id == ShardId::FIRST { first } else { second }
    }

    /// What the app's procedure `name` with `args` replies.
    fn run(&self, name: &str, args: &[&str]) -> Result<Interpreted, Error> {
        self.run_call(&crate::fixture::call(name, args))
    }

    fn run_call(&self, call: &oleaph_storage::Call) -> Result<Interpreted, Error> {
        Direct::new(self)
            .run_call(SpaceId::DEFAULT, call)
            .now_or_never()
            .expect("ready")
    }

    /// The value of the app's key `name` as the shards have it now, empty
    /// when it has none.
    fn value(&self, name: &str) -> Vec<u8> {
        let key = format!("app/shop/{name}").into_bytes();
        let shard = self.locate(SpaceId::DEFAULT, &key).unwrap();
        let read = answer(self.replica(shard), Call::Latest(vec![key], Quota::MOST));
        let Reply::Values(_, values) = read.now_or_never().unwrap() else {
            panic!("no value");
        };
        values.into_iter().flatten().flatten().collect()
    }

    /// How many outcalls each shard awaits an answer to.
    fn awaiting(&self) -> [usize; 2] {
        self.shards.each_ref().map(|replica| {
            let count = replica.read(|state| state.kv().outbox().count());
            count.now_or_never().unwrap().unwrap()
        })
    }

    /// Whether who proposed something hears what it came to, one less time.
    fn hears(&self) -> bool {
        let less = |unheard: usize| unheard.checked_sub(1);
        let relaxed = Ordering::Relaxed;
        self.unheard.fetch_update(relaxed, relaxed, less).is_err()
    }

    fn count_rehearsal(&self) {
        let mut rehearsals = self.rehearsals.lock();
        *rehearsals = rehearsals.checked_add(1).unwrap();
    }

    /// The shards sent a part to prepare, one entry for each try.
    fn prepared(&self) -> Vec<ShardId> {
        let sent = self.sent.lock().clone();
        let parts = sent
            .into_iter()
            .filter(|(_, command)| matches!(command, Command::Ahead(_)));
        parts.map(|(shard, _)| shard).collect()
    }
}

impl Shards for Pair {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        if let Some(moved) = &*self.moved.lock() {
            return Some(moved.id());
        }
        Some(ShardId::new(if key < self.half.as_slice() {
            ShardId::FIRST.get()
        } else {
            2
        }))
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(self.assurance)
    }

    fn installed(&self, _space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        (*app == crate::fixture::shop()).then(|| {
            (
                Editions::new(Digest::component(b"shop")),
                Allowance::DEFAULT,
            )
        })
    }

    fn paused(&self, _space: SpaceId, _app: &AppName) -> Pauses {
        self.paused.clone()
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        let moved = self.moved.lock().clone();
        moved.or_else(|| Some(self.replica(self.locate(space, key)?).shard()))
    }

    async fn refresh(&self) -> Vec<Shard> {
        *self.moved.lock() = None;
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let replica = self.replica(shard);
        Some(match call {
            Call::Txn(..) => Reply::Certified(vec![1]),
            Call::Query(asked) => {
                asked
                    .answer(
                        replica,
                        oleaph_storage::Searched::NONE,
                        Deadline::from_millis(NOW),
                    )
                    .await
            }
            Call::Rehearse(asked) => {
                self.count_rehearsal();
                let asked = self.asks.recalled(self.now(), *asked);
                asked.answer(replica, Deadline::from_millis(NOW)).await
            }
            Call::Propose(Command::Call(_)) if !self.scripted.lock().is_empty() => {
                self.scripted.lock().pop_front()?
            }
            Call::Propose(_) | Call::Hold(_) if call.proposes().is_some() => {
                let command = call.proposes()?.clone();
                self.sent.lock().push((shard, command.clone()));
                if let Some(given) = self.gives(&command) {
                    return Some(given);
                }
                if self.bars(&command) {
                    return Some(Reply::Applied(Outcome::Aborted(Abort::Uninstalled)));
                }
                if let Some(asked) = self.asks.answer(self, (shard, &command)).await {
                    return asked;
                }
                let ran = matches!(command, Command::Ahead(_) | Command::Prepare(_));
                let late = ran.then(|| self.late.lock().take()).flatten();
                if let Some(late) = late {
                    assert_eq!(self.run_call(&late), Ok(replied(&self.told.lock())));
                }
                let reply = answer(replica, call).await;
                // One that came to nothing is no write.
                let is_heard = !matches!(reply, Reply::Applied(_)) || self.hears();
                is_heard.then_some(reply)?
            }
            Call::Grounded(command, proofs) => {
                if matches!(*command, Command::Ahead(_)) {
                    self.shown.lock().push(shard);
                }
                if let Some(asked) = self.asks.answer(self, (shard, &command)).await {
                    return asked;
                }
                answer(replica, Call::Grounded(command, proofs)).await
            }
            other @ (Call::Begin | _) => answer(replica, other).await,
        })
    }

    fn now(&self) -> Deadline {
        let ran = self.began.map_or(Duration::ZERO, |began| began.elapsed());
        Deadline::from_millis(NOW).after(ran)
    }

    async fn pause(&self, length: Duration) {
        if self.began.is_some() {
            passes(length).await;
        }
        let mut pauses = self.pauses.lock();
        *pauses = pauses.checked_add(1).unwrap();
        let now = |(nth, _): &mut (usize, Command)| *nth == *pauses;
        let ending = self.ending.lock().take_if(now);
        drop(pauses);
        if let Some((_, decide)) = ending {
            let _decided = self.replica(ShardId::new(2)).apply(decide);
        }
    }

    fn next_txn(&self) -> TxnId {
        let mut next = self.next.lock();
        *next = next.checked_add(1).unwrap();
        TxnId::new(*next)
    }
}

fn replied(text: &str) -> Interpreted {
    Interpreted::Replied(text.as_bytes().to_vec())
}

#[test]
fn a_call_reads_one_shard_and_writes_another() {
    for (from, to, value) in [("a", "y", "1"), ("z", "b", "26")] {
        let pair = Pair::new();
        let [from, onto] = [from, to].map(|name| format!("app/shop/{name}"));
        assert_eq!(pair.run("copy", &[&from, &onto]), Ok(replied(value)));
        assert_eq!(pair.value(to), value.as_bytes());
        assert_eq!(pair.prepared(), [ShardId::FIRST, ShardId::new(2)]);
    }
}

/// Its shards come to the same, as each is told the same number.
#[test]
fn each_call_across_shards_has_a_number_of_its_own() {
    let pair = Pair::new();
    let copy = ["app/shop/a", "app/shop/y"];
    let numbers = || {
        assert_eq!(pair.run("copy", &copy), Ok(replied("1")));
        let sent = mem::take(&mut *pair.sent.lock());
        let asked = sent.iter().filter_map(|(_, command)| match command {
            Command::Ahead(ahead) => Some(ahead.call().request()),
            Command::Kv(_) | _ => None,
        });
        asked.collect::<Vec<_>>()
    };
    let (first, second) = (numbers(), numbers());
    for told in [&first, &second] {
        assert!(
            matches!(told[..], [Some(one), Some(other)] if one == other),
            "{told:?}"
        );
    }
    assert_ne!(first, second);
}

/// No shard is asked to run it alone first, which would cost a write that
/// comes to nothing.
#[test]
fn a_call_known_to_reach_past_one_shard_runs_across_them_at_once() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let pair = Pair::halved(HALF, assurance);
        assert_eq!(pair.run("put", &["app/shop/b"]), Ok(replied("ok")));
        let sent = pair.sent.lock().clone();
        let alone = |(_, command): &(ShardId, Command)| matches!(command, Command::Call(_));
        assert!(!sent.iter().any(alone), "{assurance:?}: {sent:?}");
    }
}

/// It runs nowhere but at its client where no member may lie, and at each
/// member where some may: these take no client's word for what it writes.
#[test]
fn a_call_that_writes_across_shards_draws_what_nobody_knows_where_it_runs_once() {
    for (assurance, drawn) in [(Assurance::Cft, "Drawn"), (Assurance::Bft, "Given")] {
        let pair = Pair::halved(HALF, assurance);
        let answer = pair.run("draw", &["app/shop/b", "app/shop/y"]);
        assert_eq!(answer, Ok(replied(drawn)), "{assurance:?}");
    }
}

/// The value that the shard of its first key gives is for the one call, which
/// every shard prepares with it, the others once shown that the first did.
#[test]
fn a_call_that_draws_across_shards_asks_once_for_a_value_and_keeps_it() {
    let pair = Pair::halved(HALF, Assurance::Bft);
    let _ran = pair.run("draw", &["app/shop/b", "app/shop/y"]).unwrap();
    let sent = pair.sent.lock().clone();
    let asked = sent.iter().filter_map(|(shard, command)| {
        let call = command.call().filter(|call| call.awaits_draw())?;
        Some((*shard, call.clone()))
    });
    let asked: Vec<_> = asked.collect();
    let [(ShardId::FIRST, asked)] = asked.as_slice() else {
        panic!("{asked:?}");
    };
    let given = asked.clone().pledged(&PLEDGE);
    let prepared = sent.iter().filter_map(|(_, command)| match command {
        Command::Ahead(ahead) => Some(ahead.call()),
        Command::Kv(_) | _ => None,
    });
    assert!(prepared.clone().count() > 0);
    assert!(prepared.into_iter().all(|call| *call == given), "{sent:?}");
    assert_eq!(*pair.shown.lock(), [ShardId::new(2)]);
}

/// The members run it, whatever becomes of this client's own try.
#[test]
fn a_call_that_was_given_a_value_is_uncertain_where_it_failed() {
    for (crowd, came) in [
        (1, Ok(replied("Given"))),
        (usize::MAX, Err(Error::Refused(Abort::Crowded))),
    ] {
        let pair = Pair::halved(HALF, Assurance::Bft);
        pair.crowd.store(crowd, SeqCst);
        assert_eq!(pair.run("draw", &["app/shop/b", "app/shop/y"]), came);
    }
    let pair = Pair::halved(HALF, Assurance::Bft);
    *pair.bars.lock() = true;
    let answer = pair.run("draw", &["app/shop/b", "app/shop/y"]);
    assert_eq!(answer, Err(Error::Uncertain));
}

//= docs/apps.md#draw-random-values
//# the node that asks for it draws the value, and tells the members with the
//# call
#[test]
fn a_call_that_only_reads_across_shards_draws_what_its_client_chose() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let pair = Pair::halved(HALF, assurance);
        let reads = crate::fixture::call("draw", &[]).with_access(Access::Read);
        assert_eq!(pair.run_call(&reads), Ok(replied("Drawn")), "{assurance:?}");
    }
}

#[test]
fn a_call_that_ran_ahead_is_logged_once_it_is_committed() {
    let _before = crate::fixture::logged("cry");
    let pair = Pair::halved(HALF, Assurance::Cft);
    let answer = pair.run("cry", &["app/shop/b", "app/shop/y"]);
    assert_eq!(answer, Ok(replied("ok")));
    let logged = crate::fixture::logged("cry");
    let [(ShardId::FIRST, entry)] = &logged[..] else {
        panic!("logged once: {logged:?}");
    };
    assert_eq!(entry.lines().count(), 1);
    assert!(entry.lines().iter().all(|line| line.text() == "sold"));
}

/// Each is kept by the shard of its handler, which the call touches no key
/// of besides.
#[test]
fn a_call_across_shards_leaves_each_timer_with_its_handler() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let pair = Pair::halved(HALF, assurance);
        assert_eq!(pair.run("later", &["y", "z"]), Ok(replied("ok")));
        assert_eq!(pair.awaiting(), [0, 2], "{assurance:?}");
        assert_eq!(pair.run("later", &["b", "z"]), Ok(replied("ok")));
        assert_eq!(pair.awaiting(), [1, 3], "{assurance:?}");
        assert_eq!(pair.run("say", &[]), Ok(replied("ok")), "{assurance:?}");
        assert_eq!(pair.awaiting(), [1, 3], "a message is not kept");
    }
}

/// The client believes the second shard, which it finds first, to hold the
/// first keys too.
#[test]
fn a_call_that_finds_its_keys_moved_learns_where_they_are() {
    let pair = Pair::new();
    let start = Span::new("", End::Before(HALF.to_vec())).unwrap();
    let stale = Shard::new(SpaceId::DEFAULT, ShardId::new(2), start, Epoch::new(1));
    *pair.moved.lock() = Some(stale);
    assert_eq!(pair.run("put", &["app/shop/b"]), Ok(replied("ok")));
    assert_eq!(*pair.moved.lock(), None, "it learned the shards afresh");
}

#[test]
fn a_call_that_only_reads_is_answered_across_shards() {
    let pair = Pair::new();
    assert_eq!(pair.run("all", &[]), Ok(replied("126")));
    let reads = crate::fixture::call("all", &[]).with_access(Access::Read);
    assert_eq!(pair.run_call(&reads), Ok(replied("126")));
}

#[test]
fn a_call_whose_reads_changed_runs_again() {
    let pair = Pair::new();
    *pair.late.lock() = Some(crate::fixture::call("put", &["app/shop/z"]));
    let copied = pair.run("copy", &["app/shop/z", "app/shop/b"]);
    assert_eq!(copied, Ok(replied("1")), "the value it has since");
    assert_eq!(pair.value("b"), b"1");
    assert_eq!(pair.prepared().len(), 6, "three tries of two parts");
}

/// Prepares a part that writes the app's key `name` on the second shard, and
/// has its end told there as a client pauses for the second time.
fn hold(pair: &Pair, name: &str) {
    let mut draft = Draft::new(Version::ZERO);
    draft.put(format!("app/shop/{name}"), "9");
    let part = draft.into_part(SpaceId::DEFAULT);
    let part = part.by(crate::fixture::shop(), Digest::component(b"shop"));
    let outline = Outline::of([part.digest().unwrap()]).unwrap();
    let (id, deadline) = (TxnId::new(99), Deadline::from_millis(NOW + 10_000));
    let primary = Primary::new(SpaceId::DEFAULT, b"app/shop/a".to_vec());
    let prepare = Prepare::new(id, primary.clone(), deadline, outline, part);
    let replica = pair.replica(ShardId::new(2));
    let prepared = replica.apply(Command::Prepare(prepare));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let abort = Decide::new(id, primary, deadline, Decision::Abort);
    *pair.ending.lock() = Some((2, Command::Decide(abort)));
}

#[test]
fn a_call_lets_who_holds_its_keys_finish_first() {
    let pair = Pair::new();
    hold(&pair, "y");
    let copied = pair.run("copy", &["app/shop/a", "app/shop/y"]);
    assert_eq!(copied, Ok(replied("1")));
    assert_eq!(pair.value("y"), b"1");
    assert_eq!(pair.prepared().len(), 2, "no shard refused its part");
    assert_eq!(*pair.pauses.lock(), 2);
}

#[test]
fn a_call_reads_what_who_holds_its_keys_left() {
    let pair = Pair::new();
    hold(&pair, "z");
    let copied = pair.run("copy", &["app/shop/z", "app/shop/b"]);
    assert_eq!(copied, Ok(replied("26")));
    assert_eq!(pair.prepared().len(), 2, "no shard refused its part");
}

#[test]
fn a_call_does_not_wait_for_a_key_it_does_not_touch() {
    let pair = Pair::new();
    hold(&pair, "x");
    let copied = pair.run("copy", &["app/shop/a", "app/shop/y"]);
    assert_eq!(copied, Ok(replied("1")));
    assert_eq!(*pair.pauses.lock(), 0);
}

#[test]
fn a_call_refused_for_good_is_not_tried_again() {
    let pair = Pair::new();
    let refused = pair.run("put", &["app/shop/b", "app/shop/y", "elsewhere"]);
    let stray = Abort::Undeclared(b"elsewhere".to_vec());
    assert_eq!(refused, Err(Error::Refused(stray)));
    assert_eq!(pair.prepared(), [], "nothing was prepared");
    assert_eq!(pair.value("b"), b"");
}

#[test]
fn only_what_may_pass_by_itself_has_a_call_tried_again() {
    let id = TxnId::new(1);
    for abort in [
        Abort::Unfounded(id),
        Abort::Reinstalled,
        Abort::RolledBack(id),
    ] {
        assert_eq!(outrun(abort), Ok(Error::Contended));
    }
    assert_eq!(
        outrun(Abort::Crowded),
        Ok(Error::Refused(Abort::Crowded)),
        "the next height has room"
    );
    let exhausted = Err(Error::Refused(Abort::Exhausted));
    assert_eq!(outrun(Abort::Exhausted), exhausted);
}

/// Two shards with half the partitions of the graph each, the app granted
/// `grants`, and the vertices added to them, two each.
fn graphed(assurance: Assurance, grants: &str) -> (Pair, [String; 4]) {
    let half = beside(Vgp::new(8192));
    let pair = Pair::halved(&half, assurance);
    for replica in &pair.shards {
        let _granted = replica.apply(Command::Install(Install::Grants {
            app: crate::fixture::shop(),
            grants: grants.parse().unwrap(),
        }));
    }
    let vertices = [(0, 1), (0, 2), (1, 9000), (1, 9001)].map(|(at, vgp)| {
        let add = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let replica: &Fake = pair.shards.get(at).unwrap();
        let outcome = replica.apply(Command::Graph(add));
        let Outcome::Graphed {
            answer: Answer::Applied(Applied::Added(vertex)),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        vertex.to_bits().to_string()
    });
    (pair, vertices)
}

#[test]
fn a_call_links_and_follows_edges_across_shards() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, b, c, d]) = graphed(assurance, "write-graph");
        assert_eq!(pair.run("link", &[&a, &c]), Ok(replied(&c)));
        assert_eq!(pair.run("link", &[&d, &c]), Ok(replied(&c)));
        assert_eq!(pair.run("link", &[&c, &b]), Ok(replied(&b)));
        assert_eq!(pair.run("reach", &[&a]), Ok(replied(&b)), "{assurance:?}");
        let reads = crate::fixture::call("reach", &[&d]).with_access(Access::Read);
        assert_eq!(pair.run_call(&reads), Ok(replied(&b)), "{assurance:?}");
    }
}

/// What a call reads at once of other shards costs it one more run, however
/// many vertices it is of.
#[test]
fn a_call_reads_many_vertices_of_another_shard_in_one_run_more() {
    let (pair, [a, b, c, d]) = graphed(Assurance::Bft, "write-graph");
    let mut runs = Vec::new();
    for (near, far) in [(&c, &a), (&d, &b)] {
        for ends in [[&a, near], [near, far]] {
            let linked = pair.run("link", &ends.map(String::as_str));
            assert!(matches!(linked, Ok(Interpreted::Replied(_))), "{linked:?}");
        }
        *pair.rehearsals.lock() = 0;
        let Ok(Interpreted::Replied(reached)) = pair.run("reach", &[&a]) else {
            panic!("it reaches {far}");
        };
        let reached = String::from_utf8(reached).unwrap();
        assert!(reached.contains(far.as_str()), "{reached}");
        runs.push(*pair.rehearsals.lock());
    }
    assert_eq!(runs, [2, 2], "one for the vertices near, one to its end");
}

/// The vertices are listed, and what lies beside them read, a run more for
/// each, however many shards hold them. A call whose list has another vertex
/// by the time it is prepared lists them again.
#[test]
fn a_call_lists_vertices_and_reads_beside_them_across_shards() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, vertices) = graphed(assurance, "write-graph");
        let shelve = |shelved: &[(&str, &str)]| {
            let shelved = shelved.iter().map(|(of, value)| format!("{of}={value}"));
            replied(&shelved.collect::<Vec<_>>().join(" "))
        };
        for (at, (vgp, value)) in [(0, (1, "1")), (1, (9000, "3"))] {
            let key = crate::fixture::beside(Vgp::new(vgp));
            let replica = pair.shards.get(at).unwrap();
            let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, value)));
            // The moment of the last command is not over yet.
            replica.tick(NOW.checked_add(5).unwrap());
        }
        let [a, b, c, d] = vertices.each_ref().map(String::as_str);
        let shelved = [(a, "1"), (b, ""), (c, "3"), (d, "")];
        *pair.rehearsals.lock() = 0;
        assert_eq!(
            pair.run("shelve", &[]),
            Ok(shelve(&shelved)),
            "{assurance:?}"
        );
        let runs = *pair.rehearsals.lock();
        let reads = crate::fixture::call("shelve", &[]).with_access(Access::Read);
        assert_eq!(pair.run_call(&reads), Ok(shelve(&shelved)), "{assurance:?}");
        let expected = if assurance == Assurance::Bft { 3 } else { 0 };
        assert_eq!(runs, expected, "a list, the keys and an answer");
    }
}

/// What two vertices have of their own is changed on the shard of each, and
/// a call run again finds what the one before it left.
#[test]
fn a_call_changes_what_vertices_have_across_shards() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, _, c, _]) = graphed(assurance, "write-graph");
        assert_eq!(pair.run("tag", &[&a]), Ok(replied("1")));
        assert_eq!(pair.run("tag", &[&a, &c]), Ok(replied("2 1")));
        assert_eq!(pair.run("tag", &[&c, &a]), Ok(replied("2 3")));
    }
}

/// A vertex added is there once the call told of it, with its edges, and the
/// next is another.
#[test]
fn a_call_adds_vertices_across_shards() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, b, c, _]) = graphed(assurance, "write-graph");
        let mut added = Vec::new();
        for near in [[&a, &c], [&a, &c], [&c, &b]] {
            let Ok(Interpreted::Replied(vertex)) = pair.run("join", &near.map(String::as_str))
            else {
                panic!("{assurance:?}");
            };
            let vertex = String::from_utf8(vertex).unwrap();
            assert_eq!(pair.run("there", &[&vertex]), Ok(replied("true")));
            assert!(!added.contains(&vertex), "{assurance:?}: {vertex} twice");
            added.push(vertex);
        }
        assert_eq!(pair.run("tag", &[&added[0], &c]), Ok(replied("2 1")));
        assert_eq!(
            pair.run("link", &[&b, &a]),
            Ok(replied(&format!("{a} {}", added[2])))
        );
    }
}

/// Another vertex took the number the call told of: it runs again, and its
/// vertex goes to a partition close by, where the others do not.
#[test]
fn a_call_whose_vertex_would_get_another_number_runs_again() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, _, c, _]) = graphed(assurance, "write-graph");
        let Ok(Interpreted::Replied(first)) = pair.run("join", &[&c, &c, &a]) else {
            panic!("{assurance:?}");
        };
        // Beside `c`: the ghost of `a` that its edge brought is no vertex.
        let first: u64 = String::from_utf8(first).unwrap().parse().unwrap();
        *pair.late.lock() = Some(crate::fixture::call("join", &[&c, &c, &a]));
        pair.told.lock().clone_from(&(first + 1).to_string());
        let second = pair.run("join", &[&c, &c, &a]);
        let Ok(Interpreted::Replied(second)) = second else {
            panic!("{assurance:?}: {second:?}");
        };
        let second: u64 = String::from_utf8(second).unwrap().parse().unwrap();
        let [first, second] = [first, second].map(|vertex| vertex >> 32);
        assert!(
            (1..64).contains(&(first ^ second)),
            "{assurance:?}: {first} and {second}"
        );
    }
}

/// An edge added on one shard alone is one command there.
#[test]
fn a_call_within_a_shard_s_graph_runs_there() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, b, ..]) = graphed(assurance, "write-graph");
        assert_eq!(pair.run("link", &[&a, &b]), Ok(replied(&b)));
        assert_eq!(pair.sent.lock().len(), 1, "{assurance:?}");
    }
}

#[test]
fn a_call_whose_graph_changed_runs_again() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, _, c, d]) = graphed(assurance, "write-graph");
        assert_eq!(pair.run("link", &[&a, &c]), Ok(replied(&c)));
        *pair.late.lock() = Some(crate::fixture::call("link", &[&c, &d]));
        pair.told.lock().clone_from(&d);
        let reached = pair.run("reach", &[&a]);
        assert_eq!(reached, Ok(replied(&d)), "{assurance:?}: the edge since");
    }
}

/// The shards refuse what the app is not granted, wherever it ran.
#[test]
fn an_app_changes_the_graph_across_shards_as_it_is_granted() {
    let ungranted = Err(Error::Refused(Abort::Ungranted));
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, _, c, _]) = graphed(assurance, "read-graph");
        assert_eq!(pair.run("reach", &[&c]), Ok(replied("")), "{assurance:?}");
        assert_eq!(pair.run("link", &[&a, &c]), ungranted, "{assurance:?}");
        let (bare, [_, _, far, _]) = graphed(assurance, "read:users/");
        assert_eq!(bare.run("reach", &[&far]), ungranted, "{assurance:?}");
    }
}

/// `call`, delivering a message.
fn delivering(call: oleaph_storage::Call) -> oleaph_storage::Call {
    let until = Deadline::from_millis(NOW.checked_add(60_000).unwrap());
    call.delivering(Delivery::new(MessageId::new([1; 20]), until))
}

/// A message whose call changes both shards does so once, however often it
/// is delivered, and every delivery is told what the first replied.
#[test]
fn a_message_is_taken_once_across_shards() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let (pair, [a, _, c, _]) = graphed(assurance, "write-graph");
        let message = delivering(crate::fixture::call("tag", &[&a, &c]));
        for _ in 0..2 {
            assert_eq!(pair.run_call(&message), Ok(replied("1 1")));
        }
        let since = pair.run("tag", &[&a, &c]);
        assert_eq!(since, Ok(replied("2 2")), "{assurance:?}: it ran once");
    }
}

/// Whoever delivers it hears what the clock of the shard that notes it
/// shows, the first time and later.
#[test]
fn a_message_across_shards_tells_the_clock_of_its_first_key() {
    let pair = Pair::halved(HALF, Assurance::Cft);
    let message = delivering(crate::fixture::call("copy", &["app/shop/z", "app/shop/b"]));
    let home = pair.locate(SpaceId::DEFAULT, b"app/shop/z").unwrap();
    // It commits after the shards prepared it, and being told of it again
    // moves no clock.
    let shown = Deadline::from_millis(NOW.checked_add(5).unwrap()).next();
    for after in [5, 9] {
        let clock = NOW.checked_add(after).unwrap();
        pair.replica(home).tick(clock);
        let ran = Direct::new(&pair).run_seen(SpaceId::DEFAULT, &message);
        let seen = ran.now_or_never().expect("ready");
        assert_eq!(seen, Ok((replied("26"), shown)));
    }
}

/// The shard of its first key refuses to prepare it again, and tells what it
/// came to, though the others hold the rest of its keys.
#[test]
fn a_message_taken_across_shards_is_recalled_by_one() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let pair = Pair::halved(HALF, assurance);
        let message = delivering(crate::fixture::call("copy", &["app/shop/z", "app/shop/b"]));
        assert_eq!(pair.run_call(&message), Ok(replied("26")));
        let _changed = pair.run("put", &["app/shop/z"]).unwrap();
        pair.sent.lock().clear();
        assert_eq!(pair.run_call(&message), Ok(replied("26")), "{assurance:?}");
        let asked = pair.sent.lock().last().cloned();
        assert!(
            matches!(asked, Some((ShardId::FIRST, Command::Call(_)))),
            "{assurance:?}: {asked:?}"
        );
        assert_eq!(pair.value("b"), b"26");
    }
}

/// Of two deliveries at once, the later finds the message taken as it
/// prepares, and is told what the other replied.
#[test]
fn a_message_delivered_twice_at_once_is_taken_once() {
    for assurance in [Assurance::Cft, Assurance::Bft] {
        let pair = Pair::halved(HALF, assurance);
        let message = delivering(crate::fixture::call("put", &["app/shop/b", "app/shop/y"]));
        *pair.late.lock() = Some(message.clone());
        assert_eq!(pair.run_call(&message), Ok(replied("ok")), "{assurance:?}");
        // Only the first knows the message: the other is shown so.
        let shown = pair.shown.lock().contains(&ShardId::new(2));
        assert_eq!(shown, assurance == Assurance::Bft);
        assert_eq!(pair.late.lock().take(), None, "it was delivered between");
    }
}

/// A timer's handler that writes on both shards, handed over twice, writes
/// once, and is awaited no longer.
#[test]
fn a_handler_runs_across_shards_once() {
    let [first, second] = [ShardId::FIRST, ShardId::new(2)];
    // Only the first knows a timer fired: a committee does not take the
    // client's word for it, and is shown that the first prepared its part. A
    // crash fault tolerant shard takes the client's word for what it wrote.
    let kept = [
        (Assurance::Cft, vec![], vec![]),
        (Assurance::Bft, vec![first], vec![second]),
    ];
    for (assurance, told, shown) in kept {
        let pair = Pair::halved(HALF, assurance);
        assert_eq!(pair.run("both", &["b", "y"]), Ok(replied("ok")));
        assert_eq!(pair.awaiting(), [1, 0], "with the handler's first key");
        let outbox = pair.shards[0].read(|state| {
            let awaited = state.kv().outbox().map(|(id, sent)| (id, sent.clone()));
            awaited.collect::<Vec<_>>()
        });
        let (id, sent) = outbox.now_or_never().unwrap().unwrap().remove(0);
        let handler = oleaph_storage::Call::answering(&Outcalled::fired(id), &sent);
        pair.sent.lock().clear();
        assert_eq!(pair.run_call(&handler), Ok(replied("ok")), "{assurance:?}");
        assert_eq!(pair.prepared(), told, "{assurance:?}");
        assert_eq!(*pair.shown.lock(), shown, "{assurance:?}");
        assert_eq!(pair.awaiting(), [0, 0], "{assurance:?}");
        for name in ["b", "y"] {
            assert_eq!(pair.value(name), b"rang", "{assurance:?}: {name}");
        }
        let _changed = pair.run("put", &["app/shop/b"]).unwrap();
        let again = pair.run_call(&handler);
        assert_eq!(again, Err(Error::Refused(Abort::Unawaited)));
        assert_eq!(*pair.shown.lock(), shown, "{assurance:?}: nothing to show");
        assert_eq!(pair.value("b"), b"1", "{assurance:?}: it ran once");
    }
}

/// A transaction scans both shards, and finds what it wrote itself.
#[test]
fn a_transaction_scans_a_span_that_crosses_shards() {
    let pair = Pair::halved(HALF, Assurance::Cft);
    let mut txn = Coordinator::new(&pair).begin(SpaceId::DEFAULT);
    let here = SpaceId::DEFAULT;
    let span = Span::new("app/shop/", End::Before(b"app/shop/zz".to_vec())).unwrap();
    let scanned = async {
        txn.put_in(here, b"app/shop/n", "own").await?;
        txn.scan_in(here, &span).await
    };
    let scanned = scanned.now_or_never().expect("ready").unwrap();
    let wanted = [
        ("app/shop/a", "1"),
        ("app/shop/n", "own"),
        ("app/shop/z", "26"),
    ];
    assert_eq!(
        scanned,
        wanted.map(|(key, value)| (key.into(), value.into()))
    );
}

#[test]
fn a_paused_app_runs_no_call_across_shards() {
    let mut pair = Pair::halved(HALF, Assurance::Cft);
    let until = Deadline::from_millis(NOW + 1);
    pair.paused = format!("POST+/later@{}", NOW + 1).parse().unwrap();
    let refused = Err(Error::Refused(Abort::Paused(until)));
    assert_eq!(pair.run("later", &["b", "z"]), refused);
    assert_eq!(pair.awaiting(), [0, 0]);
    pair.paused = format!("POST+/other@{}", NOW + 1).parse().unwrap();
    assert_eq!(pair.run("later", &["b", "z"]), Ok(replied("ok")));
}
