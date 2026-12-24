//! Transactions answered before their shards are told, on two real states,
//! where a test runs what tells them.

use std::cell::RefCell;
use std::sync::Arc;

use futures_util::FutureExt as _;
use oleaph_consensus::Route;
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
use oleaph_storage::{Deadline, End, Span, TxnId};
use parking_lot::Mutex;

use crate::across::telling::caught_up;
use crate::across::{Coordinator, Transacted};
use crate::direct::Direct;
use crate::remote::tests::Fake;
use crate::remote::{Call, Reply, answer};
use crate::shards::Shards;
use crate::shards::untold::{Changed, MOST_UNTOLD, Task, Untold};

const SPACE: NamespaceId = NamespaceId::DEFAULT;
const SECOND: ShardId = ShardId::new(2);

/// What a client's runtime does with what is to run apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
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
fn run() -> usize {
    let tasks = APART.take();
    let count = tasks.len();
    for task in tasks {
        task.now_or_never().unwrap();
    }
    count
}

/// The keys before `m` on the first shard, the rest on the second. What is
/// to run apart waits until a test runs it.
struct Late {
    shards: [Fake; 2],
    untold: Untold,
    begun: Mutex<Vec<ShardId>>,
}

impl Late {
    fn new(runs: Runs) -> Arc<Self> {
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
        })
    }

    /// Whether the second shard holds a part not decided yet.
    fn is_locked(&self) -> bool {
        let read = answer(&self.shards[1], Call::Latest(vec![b"z".to_vec()]));
        matches!(read.now_or_never().unwrap(), Reply::Beside(..))
    }
}

impl Shards for Late {
    fn locate(&self, _namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
        Some(if key < b"m".as_slice() {
            ShardId::FIRST
        } else {
            SECOND
        })
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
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
        Deadline::new(100)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(7)
    }

    fn untold(&self) -> Option<&Untold> {
        Some(&self.untold)
    }
}

/// Writes `new` to `a` and `z`.
fn write(shards: &impl Shards) -> Transacted {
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
        let mut txn = Coordinator::new(&late).begin_for(SPACE, &call).await;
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

/// Whether what `matters` waits while `z` on the second shard is untold.
fn waits(matters: impl Fn(ShardId, &Changed) -> bool + Send) -> bool {
    let late = Late::new(Runs::Later);
    let changed = Arc::new(Changed::keys([b"z".to_vec()]));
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
