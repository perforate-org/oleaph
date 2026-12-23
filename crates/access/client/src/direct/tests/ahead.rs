//! Calls of apps across two Byzantine fault tolerant shards, which run them
//! themselves, against replicas that apply what they are sent.

use futures_util::FutureExt as _;
use oleaph_consensus::Route;
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
use oleaph_storage::{Abort, Access, Command, Deadline, End, Interpreted, Span, TxnId, WriteBatch};
use parking_lot::Mutex;

use super::super::{Direct, outrun};
use crate::remote::tests::{Fake, NOW, with_app};
use crate::remote::{Call, Reply, answer};
use crate::shards::{Error, Shards};

/// Where the second shard starts.
const HALF: &[u8] = b"app/shop/m";

/// Two shards with the app installed, `a` at 1 on the first and `z` at 26
/// on the second, which vouch for all they apply.
struct Pair {
    shards: [Fake; 2],
    /// A call another client makes once the first ran ahead.
    late: Mutex<Option<oleaph_storage::Call>>,
    /// The commands sent, with the shard of each.
    sent: Mutex<Vec<(ShardId, Command)>>,
    next: Mutex<u128>,
}

impl Pair {
    fn new() -> Self {
        let spans = [
            Span::new("", End::Before(HALF.to_vec())),
            Span::new(HALF, End::Unbounded),
        ];
        let mut ids = [ShardId::FIRST, ShardId::new(2)].into_iter();
        let shards = spans.map(|span| {
            let id = ids.next().unwrap();
            let shard = Shard::new(NamespaceId::DEFAULT, id, span.unwrap(), Epoch::new(1));
            let replica = Fake::of(shard, Route::Here);
            replica.tick(NOW);
            let (key, value) = if id == ShardId::FIRST {
                ("app/shop/a", "1")
            } else {
                ("app/shop/z", "26")
            };
            let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, value)));
            with_app(replica, b"shop")
        });
        Self {
            shards,
            late: Mutex::new(None),
            sent: Mutex::new(Vec::new()),
            next: Mutex::new(0),
        }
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
            .run_call(NamespaceId::DEFAULT, call)
            .now_or_never()
            .expect("ready")
    }

    /// The value of the app's key `name` as the shards have it now, empty
    /// when it has none.
    fn value(&self, name: &str) -> Vec<u8> {
        let key = format!("app/shop/{name}").into_bytes();
        let shard = self.locate(NamespaceId::DEFAULT, &key).unwrap();
        let read = answer(self.replica(shard), Call::Latest(vec![key]));
        let Reply::Values(_, values) = read.now_or_never().unwrap() else {
            panic!("no value");
        };
        values.into_iter().flatten().flatten().collect()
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
    fn locate(&self, _namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
        Some(ShardId::new(if key < HALF {
            ShardId::FIRST.get()
        } else {
            2
        }))
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let replica = self.replica(shard);
        Some(match call {
            Call::Txn(..) => Reply::Certified(vec![1]),
            Call::Query(asked) => asked.answer(replica, Deadline::new(NOW)).await,
            Call::Rehearse(asked) => asked.answer(replica, Deadline::new(NOW)).await,
            Call::Propose(command) => {
                self.sent.lock().push((shard, command.clone()));
                let ran = matches!(command, Command::Ahead(_));
                let late = ran.then(|| self.late.lock().take()).flatten();
                if let Some(late) = late {
                    assert_eq!(self.run_call(&late), Ok(replied("ok")));
                }
                answer(replica, Call::Propose(command)).await
            }
            other @ (Call::Begin | _) => answer(replica, other).await,
        })
    }

    fn now(&self) -> Deadline {
        Deadline::new(NOW)
    }

    async fn pause(&self, _length: std::time::Duration) {}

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
