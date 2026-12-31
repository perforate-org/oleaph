//! Reads of two real states, one of which holds the primary of a
//! transaction, and the other a part it has not been told the end of.

use futures_util::FutureExt as _;
use lara_graph::{Direction, EdgeLabel};
use oleaph_consensus::Route;
use oleaph_graph::{
    Answer, Applied, Change, EdgeIntent, EdgeIntents, Ends, Found, GraphRead, Neighbors, Vgp,
};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decision, Draft, End, Fate, Lock, Members, Moments, Outcome,
    Outline, Part, Prepare, Primary, Quota, Scores, Span, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;

use crate::across::{Coordinator, Transacted};
use crate::direct::Direct;
use crate::remote::tests::Fake;
use crate::remote::{Ask, Call, Indexing, Place, Ranking, Reply, answer};
use crate::shards::pauses::TRIES;
use crate::shards::{Error, Shards};

const SPACE: SpaceId = SpaceId::DEFAULT;
const SECOND: ShardId = ShardId::new(2);
/// When every shard and client is.
const NOW: u64 = 100;
/// The transaction in the way.
const ID: TxnId = TxnId::new(77);

/// The keys before `m` on the first shard, the rest on the second; `a` and
/// `z` hold `old`.
struct Pair {
    shards: [Fake; 2],
    assurance: Assurance,
    /// What the first shard answers what became of a transaction, if not
    /// what it holds.
    says: Option<Reply>,
    calls: Mutex<Vec<(ShardId, Call)>>,
    pauses: Mutex<usize>,
}

impl Pair {
    fn new() -> Self {
        let spans = [
            (ShardId::FIRST, "a", Span::new("", End::Before("m".into()))),
            (SECOND, "z", Span::new("m", End::Unbounded)),
        ];
        let shards = spans.map(|(id, key, span)| {
            let shard = Shard::new(SPACE, id, span.unwrap(), Epoch::new(1));
            let replica = Fake::of(shard, Route::Here);
            replica.tick(NOW);
            let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, "old")));
            replica
        });
        Self {
            shards,
            assurance: Assurance::Cft,
            says: None,
            calls: Mutex::new(Vec::new()),
            pauses: Mutex::new(0),
        }
    }

    /// The two, with a transaction that writes `new` to `a` and `z`
    /// prepared on both until `deadline`, and decided so at the first.
    fn between(deadline: u64, decision: Option<Decision>) -> Self {
        let pair = Self::new();
        let parts = ["a", "z"].map(|key| {
            let mut draft = Draft::new(Version::new(1));
            draft.put(key, "new");
            draft.into_part(SPACE)
        });
        let outline = Outline::of(parts.iter().map(|part| part.digest().unwrap())).unwrap();
        for (replica, part) in pair.shards.iter().zip(parts) {
            let deadline = Deadline::from_millis(deadline);
            let prepare = Prepare::new(ID, primary(), deadline, outline.clone(), part);
            let prepared = replica.apply(Command::Prepare(prepare));
            assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
        }
        if let Some(decision) = decision {
            let decide = Decide::new(ID, primary(), Deadline::from_millis(deadline), decision);
            let _decided = pair.shards[0].apply(Command::Decide(decide));
        }
        pair
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        let got = Direct::new(self).get(SPACE, key.as_bytes());
        got.now_or_never().unwrap()
    }

    /// What was asked of `shard`, but for reads.
    fn asked(&self, shard: ShardId) -> Vec<Call> {
        let calls = self.calls.lock().clone();
        let of = calls.into_iter().filter(|(asked, call)| {
            *asked == shard && !matches!(call, Call::Latest(..) | Call::Begin)
        });
        of.map(|(_, call)| call).collect()
    }
}

impl Shards for Pair {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        Some(if key < b"m".as_slice() {
            ShardId::FIRST
        } else {
            SECOND
        })
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(self.assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.calls.lock().push((shard, call.clone()));
        if let (Some(says), Call::Fate(_) | Call::Txn(..)) = (&self.says, &call) {
            return Some(says.clone());
        }
        let [first, second] = &self.shards;
        let replica = if shard == ShardId::FIRST {
            first
        } else {
            second
        };
        Some(answer(replica, call).await)
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(NOW)
    }

    async fn pause(&self, _length: std::time::Duration) {
        let mut pauses = self.pauses.lock();
        *pauses = pauses.checked_add(1).unwrap();
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

fn primary() -> Primary {
    Primary::new(SPACE, "a")
}

/// The lock of the transaction in the way, until `deadline`.
fn lock(deadline: u64) -> Lock {
    Lock::new(ID, primary(), Deadline::from_millis(deadline))
}

const COMMIT: Decision = Decision::Commit(Moments::since(Deadline::from_millis(NOW)));

const OLD: &[u8] = b"old";
const NEW: &[u8] = b"new";

#[test]
fn a_read_sees_a_transaction_that_committed_before_its_shard_was_told() {
    let pair = Pair::between(1_000, Some(COMMIT));
    assert_eq!(pair.get("z"), Ok(Some(NEW.to_vec())), "the new value");
    assert_eq!(*pair.pauses.lock(), 1, "read again once");
    assert_eq!(pair.asked(ShardId::FIRST), [Call::Fate(lock(1_000))]);
    pair.calls.lock().clear();
    assert_eq!(pair.get("z"), Ok(Some(NEW.to_vec())), "and again");
    assert_eq!(pair.calls.lock().len(), 1, "the shard was told");
}

#[test]
fn a_read_finds_the_old_value_beside_a_transaction_not_decided_yet() {
    let pair = Pair::between(1_000, None);
    for key in ["a", "z"] {
        assert_eq!(pair.get(key), Ok(Some(OLD.to_vec())), "{key}");
    }
    assert_eq!(*pair.pauses.lock(), 0, "at once");
    let asked = [Call::Fate(lock(1_000)), Call::Fate(lock(1_000))];
    assert_eq!(pair.asked(ShardId::FIRST), asked, "nothing decided");
    assert!(pair.asked(SECOND).is_empty(), "nor told");
}

#[test]
fn a_read_finds_the_old_value_beside_a_transaction_that_aborted() {
    let pair = Pair::between(1_000, Some(Decision::Abort));
    assert_eq!(pair.get("z"), Ok(Some(OLD.to_vec())), "the old value");
    assert_eq!(*pair.pauses.lock(), 0, "at once");
    assert_eq!(
        pair.asked(SECOND),
        [Call::Propose(Command::Decide(
            lock(1_000).decided(Decision::Abort)
        ))],
        "the shard is told"
    );
}

#[test]
fn a_read_gives_up_while_no_one_tells_what_became_of_a_transaction() {
    for says in [
        Reply::Fate(Fate::Forgotten),
        Reply::NotLeader(None),
        Reply::Refused(Abort::Crowded),
    ] {
        let mut pair = Pair::between(1_000, Some(COMMIT));
        pair.says = Some(says.clone());
        assert_eq!(pair.get("z"), Err(Error::Contended), "{says:?}");
        assert_eq!(pair.asked(ShardId::FIRST).len(), TRIES, "{says:?}");
    }
}

#[test]
fn what_keeps_a_primary_from_telling_is_resolved_past_its_deadline() {
    let mut pair = Pair::between(1_000, Some(COMMIT));
    // A handover, decided at a key of the second shard.
    let other = Lock::new(
        TxnId::new(5),
        Primary::new(SPACE, "y"),
        Deadline::from_millis(1),
    );
    pair.says = Some(Reply::Refused(Abort::Held {
        by: other.id(),
        primary: other.primary().clone(),
        deadline: other.deadline(),
    }));
    assert_eq!(pair.get("z"), Err(Error::Contended), "not told");
    let abort = Command::Decide(other.decided(Decision::Abort));
    let told = pair.asked(SECOND);
    assert_eq!(told.first(), Some(&Call::Propose(abort)), "at its primary");
}

#[test]
fn a_write_clears_a_lock_whose_transaction_was_decided() {
    for decision in [COMMIT, Decision::Abort] {
        let pair = Pair::between(1_000, Some(decision));
        let batch = WriteBatch::new().put("z", "newer");
        let written = Direct::new(&pair).write(SPACE, batch);
        let written = written.now_or_never().unwrap();
        assert!(written.is_ok(), "{decision:?}: {written:?}");
        assert_eq!(*pair.pauses.lock(), 1, "one try more");
        assert_eq!(pair.get("z"), Ok(Some(b"newer".to_vec())), "{decision:?}");
    }
}

#[test]
fn a_transaction_clears_the_lock_that_refused_it_for_the_next() {
    let pair = Pair::between(1_000, Some(COMMIT));
    let transact = |id: &str| {
        let writing = async {
            let mut txn = Coordinator::new(&pair).begin(SPACE);
            txn.put(b"b", id).await.unwrap();
            txn.put(b"z", id).await.unwrap();
            txn.commit().await
        };
        writing.now_or_never().unwrap()
    };
    assert_eq!(transact("1"), Transacted::Aborted, "locked");
    let told = pair.asked(SECOND);
    let at = Deadline::from_millis(NOW).next();
    let committed = lock(1_000).decided(Decision::Committed(at));
    let expected = Call::Propose(Command::Decide(committed));
    assert_eq!(told.last(), Some(&expected), "told in the end");
    assert_eq!(pair.get("z"), Ok(Some(NEW.to_vec())), "cleared");
}

/// What a replica that prepared `part` of a transaction answers `call`.
fn beside(part: Part, call: Call) -> Reply {
    let replica = Fake::of(Shard::whole(SPACE, ShardId::FIRST), Route::Here);
    let prepare = Prepare::alone(ID, primary(), Deadline::from_millis(9), part).unwrap();
    let _prepared = replica.apply(Command::Prepare(prepare));
    answer(&replica, call).now_or_never().unwrap()
}

/// A part that writes `key`.
fn writing(key: &[u8]) -> Part {
    written(Version::ZERO, key)
}

/// A part that writes `key`, begun at `at`.
fn written(at: Version, key: &[u8]) -> Part {
    let mut draft = Draft::new(at);
    draft.put(key, "new");
    draft.into_part(SPACE)
}

#[test]
fn a_leader_names_the_locks_beside_each_read_of_its_newest_values() {
    let (scores, list) = (Scores::new("set"), Members::new("list"));
    let [score, item] = [scores.members().head(), list.head()].map(|head| [head, b"\0x"].concat());
    let range = Span::new("k", End::Before("l".into())).unwrap();
    let ranking = || Ranking::new(scores.clone(), Ask::Rank(b"x".to_vec()));
    let indexing = || Indexing::new(list.clone(), Place::Ahead(0), Place::Behind(0));
    for (key, call) in [
        (
            b"k".to_vec(),
            Call::Latest(vec![b"k".to_vec()], Quota::MOST),
        ),
        (b"k".to_vec(), Call::LatestRange(range.into())),
        (score, Call::LatestRanking(ranking())),
        (item, Call::LatestIndexing(indexing())),
    ] {
        let reply = beside(writing(&key), call.clone());
        let Reply::Beside(found, locks) = reply else {
            panic!("{call:?}: {reply:?}");
        };
        assert_eq!(locks, [lock(9)], "{call:?}");
        assert_eq!(beside(writing(b"other"), call.clone()), *found, "{call:?}");
    }
}

#[test]
fn a_leader_names_the_locks_beside_a_read_of_the_graph() {
    let replica = Fake::of(Shard::whole(SPACE, ShardId::FIRST), Route::Here);
    let add = |vgp| {
        let change = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let added = replica.apply(Command::Graph(change));
        let Outcome::Graphed {
            answer: Answer::Applied(Applied::Added(vertex)),
            ..
        } = added
        else {
            panic!("not added: {added:?}");
        };
        vertex
    };
    let (from, to, other) = (add(1), add(2), add(3));
    let label = EdgeLabel::new(1);
    let link = EdgeIntents::from(EdgeIntent::link(Ends::new(from, label, to)));
    let part = writing(b"k").changing(link);
    let prepare = Prepare::alone(ID, primary(), Deadline::from_millis(9), part).unwrap();
    let prepared = replica.apply(Command::Prepare(prepare));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let neighbors = |of| {
        let read = GraphRead::Neighbors(Neighbors::new(of, label, Direction::Outgoing));
        let asked = answer(&replica, Call::LatestGraph(read));
        asked.now_or_never().unwrap()
    };
    let none = Reply::Graph(Ok(Found::Neighbors(Vec::new())));
    let beside = Reply::Beside(Box::new(none.clone()), vec![lock(9)]);
    assert_eq!(neighbors(from), beside, "linked");
    assert_eq!(neighbors(other), none, "another vertex");
}

#[test]
fn a_shard_without_the_primary_key_does_not_tell_what_became_of_it() {
    let pair = Pair::new();
    let ask = |replica: &Fake| {
        let asked = answer(replica, Call::Fate(lock(9)));
        asked.now_or_never().unwrap()
    };
    let [first, second] = &pair.shards;
    assert_eq!(ask(first), Reply::Fate(Fate::Open), "its primary");
    let misrouted = ask(second);
    assert!(matches!(misrouted, Reply::Misrouted(_)), "{misrouted:?}");
}

#[test]
fn a_reply_beside_locks_holds_no_other() {
    let found = Reply::Value(None);
    let beside = Reply::Beside(Box::new(found.clone()), vec![lock(9)]);
    assert_eq!(beside.found(), &found, "what was found");
    assert_eq!(found.found(), &found, "itself");
    let nested = Reply::Beside(Box::new(beside), Vec::new());
    let bytes = nested.encode().unwrap();
    let refused = Err(oleaph_codec::DecodeError::Invalid);
    assert_eq!(Reply::decode(&bytes), refused, "nested");
}

#[cfg(feature = "bft")]
#[test]
fn a_member_answers_what_it_found_alone() {
    let found = Reply::Value(None);
    let beside = Reply::Beside(Box::new(found.clone()), vec![lock(9)]);
    assert_eq!(beside.into_found(), found);
    assert_eq!(found.clone().into_found(), found);
}

/// What a member of a committee proves of a transaction decided at `at`
/// there, after it applied `last`, and what a reader makes of it.
#[cfg(feature = "bft")]
fn proved(primary: &str, last: impl FnOnce(Primary) -> Command) -> Option<Fate> {
    use crate::proved::fixture::{ATTESTED, certified, encoded, ledger_after};
    let last = last(Primary::new(SPACE, primary));
    let ledger = ledger_after(Shard::whole(SPACE, ShardId::FIRST), Some(last));
    let claim = oleaph_bft::Claim::Txn(ID);
    let mut pair = Pair::new();
    pair.assurance = Assurance::Bft;
    pair.says = Some(Reply::Certified(encoded(&certified(
        &ledger, &claim, ATTESTED,
    ))));
    let lock = lock(9);
    super::settle(&pair, SECOND, &lock).now_or_never().flatten()
}

#[cfg(feature = "bft")]
#[test]
fn a_committee_proves_what_became_of_a_transaction() {
    let deadline = Deadline::from_millis(9);
    let prepare = |primary| {
        Command::Prepare(
            Prepare::alone(ID, primary, deadline, written(Version::new(3), b"a")).unwrap(),
        )
    };
    let abort = |primary| Command::Decide(Decide::new(ID, primary, deadline, Decision::Abort));
    assert_eq!(proved("a", prepare), Some(Fate::Open), "prepared");
    let aborted = Some(Fate::Decided(oleaph_storage::Decided::Aborted));
    assert_eq!(proved("a", abort), aborted, "aborted");
    assert_eq!(proved("b", abort), None, "another transaction");
}
