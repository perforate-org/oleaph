//! Calls across two Byzantine fault tolerant shards that await answers, which the
//! members of the first shard ask for.

use std::collections::BTreeMap;

use futures_util::future::join;
use oleaph_storage::{
    Answers, DaemonCall, DaemonTurn, Halting, Reads, Response, TxnId as Txn, Wanted,
};

use crate::remote::Rehearse;
use crate::shards::results::{Drawn, Later, Results, Work};

use super::*;

/// How long a request takes.
const TAKES: Duration = Duration::from_millis(100);

/// How long after an answer the first shard lets go of nothing of a call.
const GRACE: Duration = Duration::from_secs(10);

/// What the first shard, which has no ledger here, has asked for, as one does.
#[derive(Debug)]
pub(super) struct Asks {
    /// What each call, by what brought it, was answered.
    asked: Mutex<BTreeMap<String, Asked>>,
    /// How many requests that cannot be taken back were sent.
    payments: AtomicUsize,
    /// How often it says that it has no room.
    full: AtomicUsize,
    /// What it says of every request, if it sends none.
    refuses: Mutex<Option<Abort>>,
    /// The keys where the transactions it was told to end are decided.
    decided: Mutex<Vec<Vec<u8>>>,
    /// How often nobody hears back of it, though it sends what it is asked.
    lost: AtomicUsize,
    /// How long a request takes.
    takes: Mutex<Duration>,
    /// How long the second shard takes to let go of anything.
    lets_go: Mutex<Duration>,
}

impl Default for Asks {
    fn default() -> Self {
        Self {
            asked: Mutex::default(),
            payments: AtomicUsize::new(0),
            full: AtomicUsize::new(0),
            refuses: Mutex::new(None),
            decided: Mutex::default(),
            lost: AtomicUsize::new(0),
            takes: Mutex::new(TAKES),
            lets_go: Mutex::new(Duration::ZERO),
        }
    }
}

/// What a call was answered.
#[derive(Debug)]
struct Asked {
    answers: Answers,
    /// When that came.
    at: Deadline,
    /// What holds its keys, if it paid.
    holder: Option<Txn>,
}

fn name(call: &oleaph_storage::Call) -> String {
    format!("{:?}", call.cause().unwrap())
}

const fn aborted(abort: Abort) -> Reply {
    Reply::Applied(Outcome::Aborted(abort))
}

fn answered(had: Option<&Answers>, wanted: &Wanted, at: Deadline) -> Answers {
    let had = had.cloned().unwrap_or_default();
    let mut answers = had.after(wanted).unwrap();
    let response = || Ok(Response::new(200, Vec::new(), Vec::new()));
    let requests = wanted.requests();
    answers.extend(requests.map(|(want, _, _)| (want, at, response())));
    answers
}

impl Asks {
    /// What is `asked` to run, with what its call was answered by `now`.
    pub(super) fn recalled(&self, now: Deadline, asked: Rehearse) -> Rehearse {
        let call = asked.call().clone();
        if call.cause().is_none() {
            return asked;
        }
        let all = self.asked.lock();
        match all.get(&name(&call)).filter(|heard| heard.at <= now) {
            Some(heard) => asked.recalling(call.hearing(heard.answers.clone())),
            None => asked,
        }
    }

    /// What the shard answers `command`, if that is about a call that awaits
    /// answers: nothing at all when that is lost.
    pub(super) async fn answer(
        &self,
        pair: &Pair,
        (shard, command): (ShardId, &Command),
    ) -> Option<Option<Reply>> {
        if shard != ShardId::FIRST {
            let is_abort =
                matches!(command, Command::Decide(decide) if decide.decision() == Decision::Abort);
            let late = *self.lets_go.lock();
            if is_abort && !late.is_zero() {
                passes(late).await;
            }
            return None;
        }
        if let Command::Ahead(ahead) = command {
            return self.unheard(ahead.call(), pair.now()).map(Some);
        }
        let Command::Decide(decide) = command else {
            return None;
        };
        self.decided.lock().push(decide.primary().key().to_vec());
        if decide.decision() == Decision::Abort {
            return self.held(decide, pair.now()).map(Some);
        }
        let id = decide.id();
        let halting =
            |state: oleaph_shard::Reading<'_, _>| state.kv().prepared(id)?.halting().cloned();
        let halting = pair.shards[0].read(halting).await.unwrap()?;
        Some(self.ask(pair, (decide, halting)).await)
    }

    /// Why `call` is not prepared `now`: it was answered, or is yet to be, and was
    /// made without that.
    fn unheard(&self, call: &oleaph_storage::Call, now: Deadline) -> Option<Reply> {
        let _cause = call.cause()?;
        let hears = |heard: &Asked| heard.at <= now && call.answers() == Some(&heard.answers);
        let is_heard = self.asked.lock().get(&name(call)).map(hears)?;
        (!is_heard).then(|| aborted(Abort::Crowded))
    }

    /// Why what `decide` is of is not let go of `now`.
    fn held(&self, decide: &Decide, now: Deadline) -> Option<Reply> {
        let is_its = |heard: &&Asked| heard.holder == Some(decide.id());
        let asked = self.asked.lock();
        let at = asked.values().find(is_its).map(|heard| heard.at);
        drop(asked);
        (at?.after(GRACE) > now).then(|| {
            aborted(Abort::Held {
                by: decide.id(),
                primary: decide.primary().clone(),
                deadline: decide.deadline(),
            })
        })
    }

    /// Why the shard sends nothing for `call` `now`.
    fn refused(&self, call: &oleaph_storage::Call, now: Deadline) -> Option<Abort> {
        let refused = self.refuses.lock().clone();
        let less = |full: usize| full.checked_sub(1);
        let is_full = || self.full.fetch_update(SeqCst, SeqCst, less).is_ok();
        let why_not = |heard: &Asked| {
            if heard.at > now {
                Some(Abort::Crowded)
            } else {
                (call.answers() != Some(&heard.answers)).then_some(Abort::Answered)
            }
        };
        refused
            .or_else(|| is_full().then_some(Abort::Crowded))
            .or_else(|| self.asked.lock().get(&name(call)).and_then(why_not))
    }

    async fn ask(&self, pair: &Pair, (decide, halting): (&Decide, Halting)) -> Option<Reply> {
        let (call, wanted) = (halting.call(), halting.wanted());
        if let Some(refused) = self.refused(call, pair.now()) {
            return Some(aborted(refused));
        }
        let takes = *self.takes.lock();
        let at = pair.now().after(takes);
        let pays = !wanted.only_reads();
        let asked = Asked {
            answers: answered(call.answers(), wanted, at),
            at,
            holder: pays.then(|| decide.id()),
        };
        let _before = self.asked.lock().insert(name(call), asked);
        if pays {
            let _payments = self.payments.fetch_add(1, SeqCst);
        }
        if wanted.only_reads() {
            let primary = decide.primary().clone();
            let lets_go = Decide::new(decide.id(), primary, decide.deadline(), Decision::Abort);
            let _aborted = pair.shards[0].apply(Command::Decide(lets_go));
        }
        let less = |lost: usize| lost.checked_sub(1);
        if self.lost.fetch_update(SeqCst, SeqCst, less).is_ok() {
            return None;
        }
        passes(takes).await;
        Some(aborted(Abort::Answered))
    }

    fn paid(&self) -> usize {
        self.payments.load(SeqCst)
    }
}

/// Two shards, and a clock that runs.
fn pair() -> Pair {
    let mut pair = Pair::new();
    pair.began = Some(Instant::now());
    pair
}

/// What the call of the daemon `number` that does `steps` comes to, and when.
async fn tried(pair: &Pair, number: u64, steps: &[&str]) -> (Result<String, Error>, Duration) {
    let bot: oleaph_storage::DaemonName = format!("bot{number}").parse().unwrap();
    let numbered = DaemonCall::new(bot.clone(), DaemonTurn::new(1, 1, 1), [1; 32]);
    let call = crate::fixture::call("steps", steps).from_daemon(bot, Some(numbered));
    let ran = Box::pin(Direct::new(pair).run_metered(SpaceId::DEFAULT, &call, Reads::default()));
    let said = ran.await.map(|came| match came.into_reply() {
        Interpreted::Replied(said) | Interpreted::Failed(said) => String::from_utf8(said).unwrap(),
        other => panic!("{other:?}"),
    });
    (said, pair.began.unwrap().elapsed())
}

/// What a call says that did all its steps.
const DONE: &str = "done";

/// The parts that the first shard was sent: of which transaction, and which turn of
/// it.
fn turns(pair: &Pair) -> Vec<(Txn, u32)> {
    let sent = pair.sent.lock().clone();
    let home = sent.iter().filter(|(shard, _)| *shard == ShardId::FIRST);
    let turns = home.filter_map(|(_, command)| {
        let Command::Ahead(ahead) = command else {
            return None;
        };
        Some((ahead.id(), ahead.turn()))
    });
    turns.collect()
}

/// Whether no transaction holds anything on either shard.
async fn is_free(pair: &Pair) -> bool {
    let last = *pair.next.lock();
    for replica in &pair.shards {
        for id in 1..=last {
            let holds =
                |state: oleaph_shard::Reading<'_, _>| state.kv().prepared(TxnId::new(id)).is_some();
            if replica.read(holds).await.unwrap() {
                return false;
            }
        }
    }
    true
}

#[tokio::test(start_paused = true)]
async fn of_two_that_want_seats_on_two_shards_one_pays() {
    let pair = pair();
    let steps = ["read a", "free b1", "write b1", "write z1", "pay"];
    let other = ["read a", "free z1", "write z1", "write b1", "pay"];
    let (ann, bob) = join(tried(&pair, 1, &steps), tried(&pair, 2, &other)).await;
    let mut said = [ann.0.unwrap(), bob.0.unwrap()];
    said.sort_unstable();
    assert_eq!(said, ["done", "taken"]);
    assert_eq!(pair.asks.paid(), 1, "nobody pays for nothing");
    assert_eq!([pair.value("b1"), pair.value("z1")], [b"x", b"x"]);
    assert!(is_free(&pair).await);
}

#[tokio::test(start_paused = true)]
async fn each_answer_is_a_turn_of_the_same_transaction() {
    let pair = pair();
    let steps = ["write b1", "write z1", "pay", "write z2", "tip", "write b3"];
    let (said, at) = tried(&pair, 1, &steps).await;
    assert_eq!(
        (said, at),
        (Ok(DONE.to_owned()), TAKES * 2),
        "it waits for nothing else"
    );
    assert_eq!(pair.asks.paid(), 2);
    assert_eq!([pair.value("z2"), pair.value("b3")], [b"x", b"x"]);
    let turns = turns(&pair);
    let (first, _) = *turns.first().unwrap();
    assert_eq!(turns, [(first, 0), (first, 1), (first, 2)]);
    assert!(is_free(&pair).await);
}

/// The shard may have heard what nobody hears back of.
#[tokio::test(start_paused = true)]
async fn who_does_not_hear_of_an_answer_asks_once_more_and_pays_once() {
    let pair = pair();
    let steps = ["write b1", "write z1", "pay"];
    pair.asks.lost.store(1, SeqCst);
    let (said, at) = tried(&pair, 1, &steps).await;
    assert_eq!((said, pair.asks.paid()), (Ok(DONE.to_owned()), 1));
    assert!(at < Duration::from_secs(5), "{at:?}");
    let turns = turns(&pair).into_iter().map(|(_, turn)| turn);
    assert_eq!(
        turns.collect::<Vec<_>>(),
        [0, 1],
        "it is prepared once each"
    );
    assert!(is_free(&pair).await);
}

#[tokio::test(start_paused = true)]
async fn one_that_finds_no_room_asks_again() {
    for step in ["pay", "look"] {
        let pair = pair();
        pair.asks.full.store(3, SeqCst);
        let (said, at) = tried(&pair, 1, &["write b1", "write z1", step]).await;
        assert_eq!(
            (said, pair.asks.full.load(SeqCst)),
            (Ok(DONE.to_owned()), 0)
        );
        assert!(at < Duration::from_secs(5), "{at:?}");
        assert!(is_free(&pair).await);
    }
}

#[tokio::test(start_paused = true)]
async fn one_that_finds_no_room_for_half_a_minute_gives_up() {
    let pair = pair();
    pair.asks.full.store(usize::MAX, SeqCst);
    let (said, at) = tried(&pair, 1, &["write b1", "write z1", "pay"]).await;
    assert_eq!(said, Err(Error::Contended));
    assert!(
        at >= Duration::from_secs(30) && at < Duration::from_secs(45),
        "{at:?}"
    );
    assert!(is_free(&pair).await);
    assert_eq!(pair.asks.paid(), 0);
}

#[tokio::test(start_paused = true)]
async fn one_that_may_not_ask_ends_at_once() {
    let pair = pair();
    *pair.asks.refuses.lock() = Some(Abort::Wanting);
    let (said, at) = tried(&pair, 1, &["write b1", "write z1", "pay"]).await;
    assert_eq!(
        (said, at),
        (Err(Error::Refused(Abort::Wanting)), Duration::ZERO)
    );
    assert!(is_free(&pair).await);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_only_reads_holds_nothing_on_two_shards() {
    let pair = pair();
    let looks = ["write b1", "write z1", "look"];
    let (ann, bob) = join(tried(&pair, 1, &looks), async {
        passes(TAKES / 2).await;
        tried(&pair, 2, &["write b1", "write z1"]).await
    })
    .await;
    assert_eq!(ann, (Ok(DONE.to_owned()), TAKES));
    assert_eq!(bob, (Ok(DONE.to_owned()), TAKES / 2));
    assert!(is_free(&pair).await);
}

/// Each holds what the other wants once it paid.
#[tokio::test(start_paused = true)]
async fn of_two_that_paid_and_want_what_the_other_holds_both_go_on_in_the_end() {
    let pair = pair();
    let (ann, bob) = join(
        tried(&pair, 1, &["write b1", "write z9", "pay", "write z1"]),
        tried(&pair, 2, &["write z1", "write b9", "pay", "write b1"]),
    )
    .await;
    assert_eq!((ann.0, bob.0), (Ok(DONE.to_owned()), Ok(DONE.to_owned())));
    assert_eq!(pair.asks.paid(), 2, "neither pays again");
    let last = ann.1.max(bob.1);
    assert!(last >= GRACE && last < GRACE * 2, "{last:?}");
    assert!(is_free(&pair).await);
}

/// Whoever made it first stopped once it was answered.
#[tokio::test(start_paused = true)]
async fn one_that_was_answered_before_goes_on_from_there() {
    let pair = pair();
    let steps = ["write b1", "write z1", "pay"];
    let gone = tokio::time::timeout(TAKES / 2, tried(&pair, 1, &steps)).await;
    assert!(gone.is_err(), "it stopped half way");
    let (before, _) = *turns(&pair).first().unwrap();
    for replica in &pair.shards {
        let first = |state: oleaph_shard::Reading<'_, _>| {
            let part = state.kv().prepared(before).unwrap();
            let (primary, deadline) = (part.primary().clone(), part.deadline());
            Decide::new(part.id(), primary, deadline, Decision::Abort)
        };
        let lets_go = replica.read(first).await.unwrap();
        let _aborted = replica.apply(Command::Decide(lets_go));
    }
    passes(TAKES).await;
    let (said, _) = tried(&pair, 1, &steps).await;
    assert_eq!((said, pair.asks.paid()), (Ok(DONE.to_owned()), 1));
    let decided = pair.asks.decided.lock().clone();
    assert!(decided.len() > 1, "{decided:?}");
    assert!(
        decided.iter().all(|key| key == b"app/shop/"),
        "the shard of its first key knows its answers: {decided:?}"
    );
}

/// What a client asks for itself may be made twice, until the first shard owes it.
#[tokio::test(start_paused = true)]
async fn a_client_s_call_is_owed_before_it_asks() {
    let pair = pair();
    let call = crate::fixture::call("steps", &["write b1", "write z1", "pay"]);
    let ran = Direct::new(&pair).run_call(SpaceId::DEFAULT, &call).await;
    assert_eq!((ran, pair.asks.paid()), (Ok(replied(DONE)), 1));
    let sent = pair.sent.lock().clone();
    let mut parts = sent.iter().filter_map(|(_, command)| {
        if let Command::Ahead(ahead) = command {
            Some(ahead.call().draw())
        } else {
            None
        }
    });
    assert!(parts.all(|draw| draw.is_some()));
}

/// Keeps no results.
#[derive(Debug)]
struct Bare;

impl Results for Bare {
    fn kept(&self, _work: &Work) -> Option<Drawn> {
        None
    }

    fn drawn(&self, _work: Work) -> Later<'_, Option<Drawn>> {
        Box::pin(std::future::ready(None))
    }
}

/// It would run where it is made, which is not where requests are sent.
#[tokio::test(start_paused = true)]
async fn one_that_only_reads_is_made_by_the_members_once_it_asks() {
    let pair = pair();
    let call = crate::fixture::call("steps", &["read b1", "read z1", "look"]);
    let call = call.with_access(Access::Read);
    let results: Arc<dyn Results> = Arc::new(Bare);
    let direct = Direct::new(&pair).keeping(Some(&results));
    let ran = direct.run_call(SpaceId::DEFAULT, &call).await;
    assert_eq!(ran, Ok(replied(DONE)));
}

/// The second shard holds what nobody told it to let go of.
#[tokio::test(start_paused = true)]
async fn one_that_looks_goes_on_once_both_shards_let_go() {
    for (full, least, most) in [(0, 10, 11), (3, 10, 20)] {
        let pair = pair();
        *pair.asks.lets_go.lock() = TAKES * 10;
        pair.asks.full.store(full, SeqCst);
        let (said, at) = tried(&pair, 1, &["write b1", "write z1", "look"]).await;
        assert_eq!(said, Ok(DONE.to_owned()));
        assert!(at >= TAKES * least && at < TAKES * most, "{full}: {at:?}");
        assert!(is_free(&pair).await);
    }
}

/// Another holds what it wants for longer than it may take, and the first shard
/// lets go of nothing so soon after an answer.
#[tokio::test(start_paused = true)]
async fn one_that_gives_up_lets_go_as_soon_as_it_may() {
    let pair = pair();
    let (most, last) = (Duration::from_secs(24), Duration::from_secs(1));
    let takes = most + last;
    *pair.asks.takes.lock() = takes;
    let (ann, bob) = join(
        tried(&pair, 1, &["write b1", "write z9", "pay", "write z1"]),
        async {
            passes(most).await;
            tried(&pair, 2, &["write b2", "write z1", "pay"]).await
        },
    )
    .await;
    assert_eq!((ann.0, bob.0), (Err(Error::Contended), Ok(DONE.to_owned())));
    assert!(ann.1 >= takes + GRACE, "{:?}", ann.1);
    assert!(is_free(&pair).await);
}

#[tokio::test(start_paused = true)]
async fn one_that_gives_up_and_hears_nothing_of_that_is_uncertain() {
    let pair = pair();
    pair.asks.full.store(usize::MAX, SeqCst);
    let steps = ["write b1", "write z1", "pay"];
    let (ann, ()) = join(tried(&pair, 1, &steps), async {
        passes(Duration::from_secs(20)).await;
        pair.unheard.store(usize::MAX, Ordering::Relaxed);
    })
    .await;
    assert_eq!(ann.0, Err(Error::Uncertain));
}
