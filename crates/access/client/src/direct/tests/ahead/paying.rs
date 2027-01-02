//! Calls across two shards that await the answers to payments.

use futures_util::future::{join, join3};
use oleaph_consensus::Watched as _;
use oleaph_logs::RequestId;
use oleaph_storage::{
    Asking, DaemonCall, DaemonTurn, Destinations, Fetched, Level, Method, Reads, Request, Response,
};

use crate::Fetches;
use crate::remote::Stopped;
use crate::shards::results::Later;

use super::*;

/// How long a request takes.
pub(super) const TAKES: Duration = Duration::from_millis(100);

/// Answers each request after a while, and counts those that cannot be taken
/// back.
#[derive(Debug)]
pub(super) struct Bank {
    paid: Mutex<usize>,
    takes: Duration,
}

impl Bank {
    pub(super) fn taking(takes: Duration) -> Self {
        Self {
            paid: Mutex::new(0),
            takes,
        }
    }

    /// How many requests that cannot be taken back came.
    pub(super) fn paid(&self) -> usize {
        *self.paid.lock()
    }
}

impl Fetches for Bank {
    fn fetch<'of>(
        &'of self,
        _places: &'of Destinations,
        (_name, request): (String, &'of Request),
        _patience: Duration,
    ) -> Later<'of, Fetched> {
        if !request.method().only_reads() {
            let mut paid = self.paid.lock();
            *paid = paid.checked_add(1).unwrap();
        }
        Box::pin(async {
            passes(self.takes).await;
            Ok(Response::new(200, Vec::new(), Vec::new()))
        })
    }
}

/// Two crash fault tolerant shards whose leaders hold keys, and a clock that
/// runs.
pub(super) fn pair() -> Pair {
    let mut pair = Pair::halved(HALF, Assurance::Cft);
    pair.shards = pair.shards.map(Fake::watching);
    pair.began = Some(Instant::now());
    pair
}

/// What the call of the number `number` that does `steps` replies, whose
/// requests `bank` answers, and when.
async fn ran(pair: &Pair, bank: &Bank, number: u8, steps: &[&str]) -> (String, Duration) {
    let (said, at) = Box::pin(tried(pair, bank, number, steps)).await;
    (said.unwrap(), at)
}

async fn tried(
    pair: &Pair,
    bank: &Bank,
    number: u8,
    steps: &[&str],
) -> (Result<String, Error>, Duration) {
    tried_as(pair, bank, crate::fixture::call("steps", steps), number).await
}

/// What `call` comes to, of this `number`, and when.
async fn tried_as(
    pair: &Pair,
    bank: &Bank,
    call: oleaph_storage::Call,
    number: u8,
) -> (Result<String, Error>, Duration) {
    let call = call.numbered(RequestId::hashed([number; 16]));
    let direct = Direct::new(pair).fetching(Some(bank));
    let came = direct.run_metered(SpaceId::DEFAULT, &call, Reads::default());
    let said = came.await.map(|came| match came.into_reply() {
        Interpreted::Replied(said) | Interpreted::Failed(said) => String::from_utf8(said).unwrap(),
        other => panic!("{other:?}"),
    });
    (said, pair.began.unwrap().elapsed())
}

/// Whether nothing is held on either shard.
fn is_free(pair: &Pair) -> bool {
    let [first, second] = &pair.shards;
    [first, second]
        .iter()
        .all(|replica| replica.watches().unwrap().holds().is_empty())
}

//= docs/apps.md#await-the-answer
//# no other call writes a key that this one read or wrote, and none that may
//# write reads a key that this one wrote
#[tokio::test(start_paused = true)]
async fn of_two_that_want_seats_on_two_shards_one_pays() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let steps = ["read a", "free b1", "write b1", "write z1", "pay"];
    let other = ["read a", "free z1", "write z1", "write b1", "pay"];
    let (ann, bob) = join(ran(&pair, &bank, 1, &steps), ran(&pair, &bank, 2, &other)).await;
    let mut said = [ann.0.as_str(), bob.0.as_str()];
    said.sort_unstable();
    assert_eq!(said, ["done", "taken"]);
    assert_eq!(bank.paid(), 1, "nobody pays for nothing");
    assert_eq!([pair.value("b1"), pair.value("z1")], [b"x", b"x"]);
    assert!(is_free(&pair));
}

#[tokio::test(start_paused = true)]
async fn what_runs_again_across_shards_draws_the_same_and_pays_once() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let steps = ["write b1", "write z1", "bet", "tip"];
    let (said, at) = ran(&pair, &bank, 1, &steps).await;
    assert_eq!((said.as_str(), at), ("done", TAKES * 2));
    assert_eq!(bank.paid(), 2, "the bet and the tip");
}

#[tokio::test(start_paused = true)]
async fn those_that_share_only_what_they_read_do_not_wait() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let (ann, bob) = join(
        ran(&pair, &bank, 1, &["read a", "write b1", "write z1", "pay"]),
        ran(&pair, &bank, 2, &["read a", "write b2", "write z2", "pay"]),
    )
    .await;
    for (said, at) in [&ann, &bob] {
        assert_eq!((said.as_str(), *at), ("done", TAKES));
    }
}

#[tokio::test(start_paused = true)]
async fn one_that_only_writes_waits_too() {
    for writes in [
        ["read z1", "write b2", "write z2"].as_slice(),
        &["write b1"],
    ] {
        let (pair, bank) = (pair(), Bank::taking(TAKES));
        let pays = ["free b1", "write b1", "write z1", "pay", "write z1"];
        let (ann, bob) = join(ran(&pair, &bank, 1, &pays), async {
            passes(TAKES / 2).await;
            ran(&pair, &bank, 2, writes).await
        })
        .await;
        assert_eq!((ann.0.as_str(), bank.paid()), ("done", 1));
        assert_eq!((bob.0.as_str(), bob.1), ("done", TAKES), "{writes:?}");
        assert!(is_free(&pair));
    }
}

#[tokio::test(start_paused = true)]
async fn one_that_paid_nothing_holds_nothing_while_it_waits() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let (ann, bob, cat) = join3(
        ran(&pair, &bank, 1, &["write z1", "write b9", "pay"]),
        async {
            passes(TAKES / 4).await;
            ran(&pair, &bank, 2, &["write b1", "write z1", "pay"]).await
        },
        async {
            passes(TAKES / 2).await;
            ran(&pair, &bank, 3, &["write b1", "write z3"]).await
        },
    )
    .await;
    assert_eq!((cat.0.as_str(), cat.1), ("done", TAKES / 2), "b1 is free");
    assert_eq!((ann.0.as_str(), ann.1), ("done", TAKES));
    assert_eq!((bob.0.as_str(), bob.1), ("done", TAKES * 2));
    assert_eq!(bank.paid(), 2);
}

#[tokio::test(start_paused = true)]
async fn of_two_that_paid_and_want_what_the_other_holds_one_goes_on() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let (ann, bob) = join(
        ran(
            &pair,
            &bank,
            1,
            &["write b1", "write z9", "pay", "write z1", "tip"],
        ),
        ran(
            &pair,
            &bank,
            2,
            &["write z1", "write b9", "pay", "write b1", "tip"],
        ),
    )
    .await;
    assert_eq!([ann.0.as_str(), bob.0.as_str()], ["done", "done"]);
    assert_eq!(
        (ann.1, bob.1),
        (TAKES * 2, TAKES * 3),
        "the first does not wait"
    );
    assert_eq!(bank.paid(), 4);
    assert!(is_free(&pair));
}

#[tokio::test(start_paused = true)]
async fn a_request_that_only_reads_holds_nothing_on_two_shards() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let (ann, bob) = join(
        ran(&pair, &bank, 1, &["write b1", "write z1", "look"]),
        async {
            passes(TAKES / 2).await;
            ran(&pair, &bank, 2, &["write b1", "write z1"]).await
        },
    )
    .await;
    assert_eq!((ann.0.as_str(), ann.1), ("done", TAKES));
    assert_eq!((bob.0.as_str(), bob.1), ("done", TAKES / 2));
}

#[tokio::test(start_paused = true)]
async fn what_is_held_is_held_for_longer_as_the_next_answer_takes_its_time() {
    for wants in [["read b1", "write z2"], ["read z1", "write b2"]] {
        let (pair, bank) = (pair(), Bank::taking(Duration::from_secs(9)));
        let (ann, bob) = join(
            ran(&pair, &bank, 1, &["write b1", "write z1", "pay", "look"]),
            async {
                passes(Duration::from_secs(10)).await;
                ran(&pair, &bank, 2, &wants).await
            },
        )
        .await;
        assert_eq!((ann.0.as_str(), ann.1.as_secs()), ("done", 18));
        assert_eq!((bob.0.as_str(), bob.1.as_secs()), ("done", 18), "{wants:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn one_waits_for_others_no_longer_than_half_a_minute() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let other = RequestId::hashed([9; 16]);
    let holds = Arc::clone(pair.shards[1].watches().unwrap().holds());
    let seat = oleaph_storage::Touches::new([], [b"app/shop/z1".to_vec()]);
    let holding = async {
        for _ in 0..40 {
            let _flying = holds.take((other, oleaph_watches::Footing::Paid), &seat);
            passes(Duration::from_secs(1)).await;
        }
    };
    let ((), (said, at)) = join(
        holding,
        tried(&pair, &bank, 1, &["write b1", "write z1", "pay"]),
    )
    .await;
    assert_eq!((said, at.as_secs()), (Err(Error::Contended), 30));
    assert_eq!(bank.paid(), 0);
}

#[tokio::test(start_paused = true)]
async fn what_changed_before_it_is_held_is_read_again_first() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    // Somebody else prepared to write a seat, and is done only after a while.
    let key = b"app/shop/z1".to_vec();
    let deadline = Deadline::from_millis(NOW).after(TAKES);
    let primary = Primary::new(SpaceId::DEFAULT, key.clone());
    let mut draft = Draft::new(Version::new(1));
    draft.put(key, "y");
    let digest = Digest::component(b"shop");
    let part = draft
        .into_part(SpaceId::DEFAULT)
        .by(crate::fixture::shop(), digest);
    let outline = Outline::of([part.digest().unwrap()]).unwrap();
    let prepare = Prepare::new(TxnId::new(99), primary.clone(), deadline, outline, part);
    let prepared = pair.shards[1].apply(Command::Prepare(prepare));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let commits = async {
        passes(TAKES / 2).await;
        let all = oleaph_storage::Moments::since(Deadline::ZERO);
        let decide = Decide::new(TxnId::new(99), primary, deadline, Decision::Commit(all));
        pair.shards[1].apply(Command::Decide(decide))
    };
    let steps = ["write b1", "free z1", "write z1", "pay"];
    let (_, (said, _)) = join(commits, ran(&pair, &bank, 1, &steps)).await;
    assert_eq!((said.as_str(), bank.paid()), ("taken", 0));
    assert!(is_free(&pair));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_paid_on_one_shard_goes_on_across_two_once_that_split() {
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let mut asking = Asking::default();
    let pays = Request::new(Method::Post, "http://s/", 1);
    assert!(asking.ask(pays).unwrap().is_none());
    let wanted = Box::new(asking.wanted().unwrap());
    let split = pair.shards[0].shard();
    *pair.moved.lock() = Some(Shard::whole(SpaceId::DEFAULT, ShardId::FIRST));
    pair.scripted.lock().extend([
        Reply::Stopped(Stopped::Wants(wanted, Destinations::default())),
        Reply::Misrouted(split),
    ]);
    // The shard held for it all that it touched.
    let all = oleaph_storage::Touches::new([], [b"app/shop/b1".to_vec()]);
    let holds = Arc::clone(pair.shards[0].watches().unwrap().holds());
    let _flying = holds.hold(RequestId::hashed([1; 16]), &all);
    let (said, at) = ran(&pair, &bank, 1, &["write z1", "pay"]).await;
    assert_eq!(said, "done");
    assert!(at < TAKES * 2, "{at:?}");
    assert_eq!(bank.paid(), 1, "it does not pay again");
    assert_eq!(pair.value("z1"), b"x");
    assert!(is_free(&pair), "nor does the shard hold what it did");
}

#[tokio::test(start_paused = true)]
async fn one_that_paid_before_it_wrote_on_two_shards_is_warned() {
    let _before = crate::fixture::logged("steps");
    let (pair, bank) = (pair(), Bank::taking(TAKES));
    let steps = ["write b1", "free zearly", "pay", "write zearly"];
    assert_eq!(ran(&pair, &bank, 1, &steps).await.0, "done");
    let logged = crate::fixture::logged("steps");
    let lines = logged.iter().flat_map(|(_, entry)| entry.lines().iter());
    let warnings: Vec<_> = lines
        .filter(|line| line.text().starts_with("zearly "))
        .collect();
    let [warning] = warnings.as_slice() else {
        panic!("once: {warnings:?}");
    };
    assert_eq!(warning.level(), Level::Warn);
}

/// Whoever calls for a daemon makes a call again while nobody tells how it ended.
#[tokio::test(start_paused = true)]
async fn what_a_daemon_paid_for_is_not_paid_for_again() {
    for (half, unheard) in [(HALF, 1), (HALF, 2), (HALF, 3), (HALF, 4), (b"b", 1)] {
        let mut pair = Pair::halved(half, Assurance::Cft);
        pair.shards = pair.shards.map(Fake::watching);
        pair.began = Some(Instant::now());
        let bank = Bank::taking(TAKES);
        let turn = DaemonTurn::new(1, 1, 1);
        let named: oleaph_storage::DaemonName = "bot".parse().unwrap();
        let numbered = DaemonCall::new(named.clone(), turn, [1; 32]);
        let buys = crate::fixture::call("steps", &["write b1", "write z1", "pay"]);
        let buys = buys.from_daemon(named, Some(numbered));
        pair.unheard.store(unheard, Ordering::Relaxed);
        for number in 1..=2 {
            let (said, _) = Box::pin(tried_as(&pair, &bank, buys.clone(), number)).await;
            assert_eq!(
                said.as_deref(),
                Ok("done"),
                "{number} of {half:?}, {unheard} unheard"
            );
            assert_eq!(bank.paid(), 1, "{number} of {half:?}, {unheard} unheard");
        }
        assert_eq!(pair.unheard.load(Ordering::Relaxed), 0, "one was lost");
        assert!(is_free(&pair));
    }
}
