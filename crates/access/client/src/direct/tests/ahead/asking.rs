//! Calls across two Byzantine fault tolerant shards that await answers, which the
//! members of the first shard ask for.

use std::collections::BTreeMap;

use futures_util::future::join;
use oleaph_storage::{
    Answers, DaemonCall, DaemonTurn, Halting, Reads, Response, TxnId as Txn, Wanted,
};

use crate::remote::Rehearse;

use super::*;

/// How long a request takes.
const TAKES: Duration = Duration::from_millis(100);

/// How long after an answer the first shard lets go of nothing of a call.
const GRACE: Duration = Duration::from_secs(10);

/// What the first shard, which has no ledger here, has asked for, as one does.
#[derive(Debug, Default)]
pub(super) struct Asks {
    /// What each call, by what brought it, was answered.
    asked: Mutex<BTreeMap<String, Asked>>,
    /// How many requests that cannot be taken back were sent.
    payments: AtomicUsize,
    /// How often it says that it has no room.
    full: AtomicUsize,
    /// What it says of every request, if it sends none.
    refuses: Mutex<Option<Abort>>,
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
            return None;
        }
        if let Command::Ahead(ahead) = command {
            return self.unheard(ahead.call(), pair.now()).map(Some);
        }
        let Command::Decide(decide) = command else {
            return None;
        };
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
        let at = pair.now().after(TAKES);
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
        if !pair.hears() {
            return None;
        }
        passes(TAKES).await;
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
    let sent = pair.sent.lock().clone();
    let home = sent.iter().filter(|(shard, _)| *shard == ShardId::FIRST);
    let turns = home.filter_map(|(_, command)| {
        let Command::Ahead(ahead) = command else {
            return None;
        };
        Some((ahead.id(), ahead.turn()))
    });
    let turns: Vec<_> = turns.collect();
    let (first, _) = *turns.first().unwrap();
    assert_eq!(turns, [(first, 0), (first, 1), (first, 2)]);
    assert!(is_free(&pair).await);
}

/// The shard may have heard what nobody hears back of.
#[tokio::test(start_paused = true)]
async fn who_does_not_hear_of_an_answer_asks_once_more_and_pays_once() {
    let pair = pair();
    let steps = ["write b1", "write z1", "pay"];
    // The parts are heard of, and not that the requests are sent.
    pair.unheard.store(1, Ordering::Relaxed);
    let asked = pair.asks.full.load(SeqCst);
    assert_eq!(asked, 0);
    let (said, at) = tried(&pair, 1, &steps).await;
    assert_eq!((said, pair.asks.paid()), (Ok(DONE.to_owned()), 1));
    assert!(at < Duration::from_secs(5), "{at:?}");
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
