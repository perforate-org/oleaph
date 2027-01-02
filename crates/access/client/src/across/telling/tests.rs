//! Transactions answered before their shards are told, on two real states,
//! where a test runs what tells them.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_consensus::{Replicated, Route};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Command, Deadline, Draft, End, Outline, Prepare, Primary, Quota, Span, TxnId, Version,
};
use parking_lot::Mutex;

use crate::across::telling::{caught_up, caught_up_on};
use crate::across::{Coordinator, Transacted};
use crate::direct::{Direct, Errand, Returned, Tries};
use crate::remote::tests::Fake;
use crate::remote::{Call, Reply, answer};
use crate::shards::Shards;
use crate::shards::untold::{Changed, MOST_UNTOLD, Task, Untold};

pub(in crate::across) const SPACE: SpaceId = SpaceId::DEFAULT;
pub(in crate::across) const SECOND: ShardId = ShardId::new(2);

/// What a client's runtime does with what is to run apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::across) enum Runs {
    /// It runs it when a test says so.
    Later,
    /// It gives it back.
    Nothing,
}

thread_local! {
    /// What is to run apart, until a test runs it.
    static APART: RefCell<Vec<Task>> = const { RefCell::new(Vec::new()) };
}

#[expect(clippy::unnecessary_wraps, reason = "another runtime gives it back")]
fn later(task: Task) -> Result<(), Task> {
    APART.with_borrow_mut(|tasks| tasks.push(task));
    Ok(())
}

/// Runs what waits to run apart: how many there were.
pub(in crate::across) fn run() -> usize {
    let tasks = APART.take();
    let count = tasks.len();
    for task in tasks {
        task.now_or_never().unwrap();
    }
    count
}

/// What is done as a client pauses for the time beside it.
type Turn = (usize, fn());

/// The keys before `m` on the first shard, the rest on the second. What is
/// to run apart waits until a test runs it.
pub(in crate::across) struct Late {
    shards: [Fake; 2],
    untold: Untold,
    begun: Mutex<Vec<ShardId>>,
    /// How often a client paused, and what is done as it does so for the
    /// time beside it.
    pauses: Mutex<usize>,
    turn: Mutex<Option<Turn>>,
}

impl Late {
    pub(in crate::across) fn new(runs: Runs) -> Arc<Self> {
        let halves = [
            (ShardId::FIRST, Span::new("", End::Before("m".into()))),
            (SECOND, Span::new("m", End::Unbounded)),
        ];
        let shards = halves.map(|(id, span)| {
            let shard = Shard::new(SPACE, id, span.unwrap(), Epoch::new(1));
            Fake::of(shard, Route::Here)
        });
        Arc::new(Self {
            shards,
            untold: Untold::new(match runs {
                Runs::Later => later,
                Runs::Nothing => Err,
            }),
            begun: Mutex::default(),
            pauses: Mutex::default(),
            turn: Mutex::default(),
        })
    }

    /// Has `turn` done as a client pauses for the `nth` time.
    pub(in crate::across) fn on_pause(&self, nth: usize, turn: fn()) {
        *self.turn.lock() = Some((nth, turn));
    }

    /// Sets the shards' clocks to `millis`.
    pub(in crate::across) fn tick(&self, millis: u64) {
        for shard in &self.shards {
            shard.tick(millis);
        }
    }

    /// How often a client paused.
    pub(in crate::across) fn pauses(&self) -> usize {
        *self.pauses.lock()
    }

    /// Prepares a part of a transaction that writes `z`, and is not decided.
    pub(in crate::across) fn prepare_only(&self) {
        let mut draft = Draft::new(Version::ZERO);
        draft.put("z", "new");
        let part = draft.into_part(SPACE);
        let outline = Outline::of([part.digest().unwrap()]).unwrap();
        let primary = Primary::new(SPACE, b"a".to_vec());
        let prepare = Prepare::new(
            TxnId::new(9),
            primary,
            Deadline::from_millis(1_000),
            outline,
            part,
        );
        let _prepared = self.shards[1].apply(Command::Prepare(prepare));
        assert!(self.is_locked());
    }

    /// Whether the second shard holds a part not decided yet.
    pub(in crate::across) fn is_locked(&self) -> bool {
        let read = answer(
            &self.shards[1],
            Call::Latest(vec![b"z".to_vec()], Quota::MOST),
        );
        matches!(read.now_or_never().unwrap(), Reply::Beside(..))
    }
}

impl Shards for Late {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        Some(if key < b"m".as_slice() {
            ShardId::FIRST
        } else {
            SECOND
        })
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        if matches!(call, Call::Begin) {
            self.begun.lock().push(shard);
        }
        let [first, second] = &self.shards;
        let replica = if shard == SECOND { second } else { first };
        Some(answer(replica, call).await)
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(100)
    }

    async fn pause(&self, _length: Duration) {
        let mut pauses = self.pauses.lock();
        *pauses = pauses.checked_add(1).unwrap();
        let turn = self.turn.lock().filter(|(nth, _)| *nth == *pauses);
        drop(pauses);
        if let Some((_, turn)) = turn {
            turn();
        }
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        let [first, second] = self.shards.each_ref().map(Replicated::shard);
        let shard = self.locate(space, key)?;
        Some(if shard == SECOND { second } else { first })
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(7)
    }

    fn untold(&self) -> Option<&Untold> {
        Some(&self.untold)
    }
}

/// Writes `new` to `a` and `z`.
pub(in crate::across) fn write(shards: &impl Shards) -> Transacted {
    let written = async {
        let mut txn = Coordinator::new(shards).begin(SPACE);
        txn.put(b"a", "new").await.unwrap();
        txn.put(b"z", "new").await.unwrap();
        txn.commit().await
    };
    written.now_or_never().unwrap()
}

#[test]
fn a_transaction_is_answered_before_its_other_shards_are_told() {
    let late = Late::new(Runs::Later);
    assert!(matches!(write(&late), Transacted::Committed(_)));
    assert!(late.is_locked(), "not told yet");
    assert_eq!(run(), 1, "all at once");
    assert!(!late.is_locked(), "told");
    let got = Direct::new(&late).get(SPACE, b"z").now_or_never().unwrap();
    assert_eq!(got, Ok(Some(b"new".to_vec())));
}

#[test]
fn a_transaction_is_answered_after_them_where_nothing_tells_them_apart() {
    let late = Late::new(Runs::Nothing);
    assert!(matches!(write(&late), Transacted::Committed(_)));
    assert!(!late.is_locked(), "nothing runs apart");
    let alone = Late::new(Runs::Later);
    assert!(matches!(write(&*alone), Transacted::Committed(_)));
    assert_eq!(run(), 0, "one not shared may be gone");
    assert!(!alone.is_locked());
}

#[test]
fn a_transaction_is_answered_after_them_when_too_many_are_untold() {
    let late = Late::new(Runs::Later);
    let changed = Arc::new(Changed::default());
    let owe = || late.untold.owe(SECOND, &changed);
    let mut owed: Vec<_> = (0..MOST_UNTOLD).map(|_| owe().unwrap()).collect();
    assert!(owe().is_none(), "no more");
    drop(owed.pop());
    assert!(owe().is_some(), "one was told");
    owed.push(owe().unwrap());
    let call = crate::fixture::call("get", &["b"]);
    let ended = async {
        let mut txn = Coordinator::new(&late)
            .begin_for((SPACE, &call), None)
            .await;
        txn.put(b"a", "new").await.unwrap();
        txn.put(b"z", "new").await.unwrap();
        txn.commit().await
    };
    let ended = ended.now_or_never().unwrap();
    assert!(matches!(ended, Transacted::Committed(_)), "{ended:?}");
    assert_eq!(run(), 0, "nothing is left to tell");
    assert!(!late.is_locked());
}

#[test]
fn a_transaction_begins_on_a_shard_once_it_is_told() {
    let late = Late::new(Runs::Later);
    assert!(matches!(write(&late), Transacted::Committed(_)));
    late.begun.lock().clear();
    let mut read = Box::pin(async {
        let mut txn = Coordinator::new(&late).begin(SPACE);
        let first = txn.get(b"a").await.unwrap();
        (first, txn.get(b"y").await.unwrap())
    });
    assert_eq!(read.as_mut().now_or_never(), None, "it waits");
    assert_eq!(*late.begun.lock(), [ShardId::FIRST], "at the second");
    assert_eq!(run(), 1);
    let read = read.now_or_never().unwrap();
    assert_eq!(read, (Some(b"new".to_vec()), None));
}

#[test]
fn a_page_is_read_from_a_shard_once_it_is_told_of_what_changed_in_it() {
    let late = Late::new(Runs::Later);
    assert!(matches!(write(&late), Transacted::Committed(_)));
    let page = |start: &'static str| {
        let late = Arc::clone(&late);
        Box::pin(async move {
            let page = Direct::new(&late).page(SPACE, start.as_bytes()).await;
            page.unwrap().into_parts().0.len()
        })
    };
    let first = page("a").now_or_never();
    assert_eq!(first, Some(1), "the first shard is told");
    let past = page("zz").now_or_never();
    assert_eq!(past, Some(0), "nothing changed there");
    let mut second = page("z");
    assert_eq!(second.as_mut().now_or_never(), None, "it waits");
    assert_eq!(run(), 1);
    assert_eq!(second.now_or_never(), Some(1));
}

#[test]
fn a_query_goes_elsewhere_once_every_shard_is_told() {
    let late = Late::new(Runs::Later);
    assert!(matches!(write(&late), Transacted::Committed(_)));
    let errand = Errand::new(&late, SPACE, None, &Tries::default());
    let mut sent = Box::pin(errand.send(&late, Vec::new()));
    assert_eq!(sent.as_mut().now_or_never(), None, "it waits");
    assert_eq!(run(), 1);
    // No queries run at these.
    assert_eq!(sent.now_or_never(), Some(Returned::Declined));
}

#[test]
fn a_shard_is_caught_up_once_it_is_told_of_all() {
    let late = Late::new(Runs::Later);
    let changed = Arc::new(Changed::from_iter([b"z".to_vec()]));
    let owed = late.untold.owe(SECOND, &changed).unwrap();
    let first = caught_up_on(&late, ShardId::FIRST, |_| true).now_or_never();
    assert_eq!(first, Some(()), "another shard");
    let other = caught_up_on(&late, SECOND, |owes| owes.has(b"y"));
    assert_eq!(other.now_or_never(), Some(()), "another key");
    let mut second = Box::pin(caught_up_on(&late, SECOND, |owes| owes.has(b"z")));
    assert_eq!(second.as_mut().now_or_never(), None);
    drop(owed);
    assert_eq!(second.now_or_never(), Some(()));
}

/// Whether what `matters` waits while `z` on the second shard is untold.
fn waits(matters: impl Fn(ShardId, &Changed) -> bool + Send) -> bool {
    let late = Late::new(Runs::Later);
    let changed = Arc::new(Changed::from_iter([b"z".to_vec()]));
    let owed = late.untold.owe(SECOND, &changed).unwrap();
    let mut wait = Box::pin(caught_up(&late, matters));
    let waited = wait.as_mut().now_or_never().is_none();
    drop(owed);
    if waited {
        assert_eq!(wait.now_or_never(), Some(()), "told");
    }
    waited
}

#[test]
fn who_is_about_what_a_shard_is_not_told_of_waits_for_it() {
    assert!(waits(|_, _| true), "all");
    assert!(waits(|on, changed| on == SECOND && changed.has(b"z")));
    assert!(!waits(|on, _| on == ShardId::FIRST), "another shard");
    assert!(!waits(|_, changed| changed.has(b"y")), "another key");
}
