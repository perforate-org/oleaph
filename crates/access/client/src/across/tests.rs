//! What a transaction across shards sends each of them, and how it ends.

use futures_util::FutureExt as _;
use oleaph_meta::{Assurance, Mix};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, AppName, Barred, Command, Deadline, Decide, Decision, Digest, End, Ends, KvOp, Moments,
    Outcome, Primary, Span, Stamp, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;

use super::{Coordinator, Mixed, Transacted};
use crate::direct::Direct;

/// When every transaction here commits.
const COMMITTED: Stamp = Stamp::new(Version::new(3), Deadline::from_millis(90));

/// The moments any transaction may commit at, for its part on shard `id`: a
/// value it reads on the first shard expires at 95, and one on the second at
/// 98.
fn moments_on(id: ShardId) -> Moments {
    let expires = if id == ShardId::FIRST { 95 } else { 98 };
    let prepared = Deadline::from_millis(id.get().saturating_mul(10));
    Moments::past(prepared).until(Deadline::from_millis(expires))
}

/// What shard `id` answers a prepare.
fn prepared_on(id: ShardId) -> Outcome {
    Outcome::Prepared {
        version: Version::new(2),
        moments: moments_on(id),
    }
}
use crate::remote::{Call, Progress, Reply};
use crate::shards::{Error, Shards};

/// Keys before `m` on the first shard, the rest on shard 2.
fn held(id: ShardId) -> Shard {
    let span = if id == ShardId::FIRST {
        Span::new("", End::Before(b"m".to_vec()))
    } else {
        Span::new("m", End::Unbounded)
    };
    Shard::new(SpaceId::DEFAULT, id, span.unwrap(), Epoch::new(1))
}

/// Two shards that begin at version 1 and decide as told; `refusing`
/// answers every prepare with its reply instead.
struct Two {
    refusing: Option<(ShardId, Reply)>,
    /// How the default space is kept.
    assurance: Assurance,
    /// The deadline each prepare carried.
    deadlines: Mutex<Vec<Deadline>>,
    decided: Mutex<Vec<(ShardId, Decision)>>,
    /// The writes each prepare carried.
    prepared: Mutex<Vec<(ShardId, Vec<KvOp>)>>,
    /// The app whose call wrote each part prepared, if one did.
    writers: Mutex<Vec<Option<(AppName, Digest)>>>,
    /// The proofs asked for.
    proved: Mutex<Vec<(ShardId, Progress)>>,
}

impl Two {
    fn new(refusing: Option<(ShardId, Reply)>) -> Self {
        Self {
            refusing,
            assurance: Assurance::Cft,
            deadlines: Mutex::new(Vec::new()),
            decided: Mutex::new(Vec::new()),
            prepared: Mutex::new(Vec::new()),
            writers: Mutex::new(Vec::new()),
            proved: Mutex::new(Vec::new()),
        }
    }

    /// How shard `id` takes `decide`.
    fn decide(&self, id: ShardId, decide: &Decide) -> Reply {
        self.decided.lock().push((id, decide.decision()));
        if let Some(barred @ Reply::Applied(Outcome::Aborted(Abort::Barred(_)))) = self.refused(id)
        {
            return barred;
        }
        Reply::Applied(match decide.decision() {
            Decision::Commit(_) | Decision::Committed(_) => Outcome::Decided(COMMITTED),
            Decision::Abort | _ => Outcome::Aborted(Abort::RolledBack(decide.id())),
        })
    }

    /// How shard `id` takes `command`, a decision with proofs.
    fn grounded(&self, id: ShardId, command: &Command) -> Option<Reply> {
        if let Command::Decide(decide) = command {
            Some(self.decide(id, decide))
        } else {
            None
        }
    }

    fn refused(&self, id: ShardId) -> Option<Reply> {
        let (shard, reply) = self.refusing.as_ref()?;
        (*shard == id).then(|| reply.clone())
    }
}

impl Shards for Two {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        if space != SpaceId::DEFAULT {
            return None;
        }
        Some(if key < b"m".as_slice() {
            ShardId::FIRST
        } else {
            ShardId::new(2)
        })
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        (space == SpaceId::DEFAULT).then_some(self.assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![held(ShardId::FIRST), held(ShardId::new(2))]
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let id = shard;
        Some(match call {
            Call::Begin => Reply::Begun {
                shard: held(id),
                at: Version::new(1),
            },
            Call::Propose(Command::Prepare(_)) if self.refused(id).is_some() => self.refused(id)?,
            Call::Propose(Command::Prepare(prepare)) => {
                self.deadlines.lock().push(prepare.deadline());
                let writes = prepare.transaction().writes().ops().to_vec();
                self.prepared.lock().push((id, writes));
                let by = prepare.part().writer();
                self.writers
                    .lock()
                    .push(by.map(|by| (by.app().clone(), by.release().digest())));
                Reply::Applied(prepared_on(id))
            }
            Call::Get { at, .. } if at == Version::new(1) => Reply::Value(Some(b"old".to_vec())),
            Call::Txn(_, progress) => {
                self.proved.lock().push((id, progress));
                Reply::Certified(vec![1])
            }
            Call::Grounded(command, _) => self.grounded(id, &command)?,
            Call::Propose(Command::Decide(decide)) => self.decide(id, &decide),
            other @ (Call::Get { .. }
            | Call::Latest(..)
            | Call::Stored(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::History(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Search(_)
            | Call::Words(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Query(_)
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Live(_)
            | Call::Readiness(_)
            | Call::Parting(_)
            | Call::Publish(_)
            | Call::Hearing(_)
            | Call::Within(..)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Share(_)
            | Call::Hold(_)
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Propose(_)
            | Call::Submit(_)
            | Call::Deliver(..)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Listed(..)
            | Call::Mails(_)
            | Call::Parcel { .. }
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. }) => Reply::Failed(format!("{other:?}")),
        })
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

fn put_a_and_z(shards: &Two) -> Transacted {
    async {
        let mut txn = Coordinator::new(shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await.unwrap();
        txn.put(b"z", "1").await.unwrap();
        txn.commit().await
    }
    .now_or_never()
    .unwrap()
}

#[test]
fn reads_see_the_shard_and_then_the_writes() {
    let shards = Two::new(None);
    let committed = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        let old = Some(b"old".to_vec());
        assert_eq!(txn.get(b"a").await.unwrap(), old, "the shard");
        txn.put(b"a", "1").await.unwrap();
        assert_eq!(txn.get(b"a").await.unwrap(), Some(b"1".to_vec()), "own");
        txn.delete(b"z").await.unwrap();
        assert_eq!(txn.get(b"z").await.unwrap(), None, "own delete");
        txn.commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(committed, Transacted::Committed(Version::new(3)));
    let prepared = shards.prepared.lock().clone();
    let put = KvOp::Put {
        key: b"a".to_vec(),
        value: b"1".to_vec(),
        ends: Ends::Never,
    };
    let delete = KvOp::Delete { key: b"z".to_vec() };
    let expected = [(ShardId::FIRST, vec![put]), (ShardId::new(2), vec![delete])];
    assert_eq!(prepared, expected, "each shard's writes");
}

#[test]
fn what_was_read_is_checked_without_the_writes() {
    let shards = Two::new(None);
    let verified = |keys: &[&str]| {
        let keys = keys.iter().map(|key| key.as_bytes().to_vec()).collect();
        let checking = async {
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            drop(txn.get_many_in(SpaceId::DEFAULT, keys).await?);
            assert!(!txn.writes(), "nothing yet");
            txn.put(b"b", "1").await?;
            assert!(txn.writes(), "a key");
            txn.try_verify().await
        };
        checking.now_or_never().unwrap()
    };
    let at = Version::new(1);
    assert_eq!(verified(&["a"]), Ok(Transacted::Committed(at)));
    assert_eq!(*shards.prepared.lock(), [], "one shard needs no check");
    let checked = verified(&["a", "z"]);
    assert!(
        matches!(checked, Ok(Transacted::Committed(_))),
        "{checked:?}"
    );
    let parts = [ShardId::FIRST, ShardId::new(2)].map(|id| (id, Vec::new()));
    assert_eq!(*shards.prepared.lock(), parts, "reads alone");
}

#[test]
fn a_transaction_that_wrote_nothing_ends_without_a_commit() {
    let shards = Two::new(None);
    let ended = |writes: &[&[u8]]| {
        let ending = async {
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            assert!(!txn.is_begun(), "it did nothing");
            drop(txn.get(b"a").await?);
            assert!(txn.is_begun(), "it read");
            for key in writes {
                txn.put(key, "1").await?;
            }
            txn.try_end().await
        };
        ending.now_or_never().unwrap()
    };
    let read = Transacted::Committed(Version::new(1));
    assert_eq!(ended(&[]), Ok(read), "what one shard held");
    assert_eq!(*shards.prepared.lock(), [], "which needs no check");
    let written = Transacted::Committed(Version::new(3));
    assert_eq!(ended(&[b"b", b"z"]), Ok(written), "what it wrote");
    let wrote: usize = shards
        .prepared
        .lock()
        .iter()
        .map(|(_, ops)| ops.len())
        .sum();
    assert_eq!(wrote, 2, "both writes");
}

#[test]
fn a_shard_that_decided_already_is_as_good_as_prepared() {
    let decided = Reply::Applied(Outcome::Decided(COMMITTED));
    let shards = Two::new(Some((ShardId::new(2), decided)));
    assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
    let at = Moments::past(COMMITTED.moment());
    let expected = Decision::Commit(moments_on(ShardId::FIRST).and(at));
    let (_, primary) = shards.decided.lock()[0];
    assert_eq!(primary, expected, "no earlier than it was decided at");
}

#[test]
fn what_was_read_and_changed_since_is_told() {
    let at = Version::new(1);
    let stale = Reply::Applied(Outcome::Aborted(Abort::Conflict {
        key: b"z".to_vec(),
        version: at,
    }));
    let shards = Two::new(Some((ShardId::new(2), stale)));
    let checking = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        let keys = vec![b"a".to_vec(), b"z".to_vec()];
        drop(txn.get_many_in(SpaceId::DEFAULT, keys).await?);
        txn.try_verify().await
    };
    assert_eq!(checking.now_or_never().unwrap(), Ok(Transacted::Aborted));
}

#[test]
fn a_call_of_an_app_run_ahead_names_the_app_in_every_part() {
    let shards = Two::new(None);
    let shop = crate::fixture::shop();
    let digest = Digest::component(b"shop 1");
    let call = crate::fixture::call("put", &["app/shop/a", "z"]).with_shared(vec![b"z".to_vec()]);
    let kept = oleaph_storage::Kept::installed(
        Some(std::sync::Arc::from(b"shop 1".as_slice())),
        oleaph_storage::Allowance::DEFAULT,
        digest,
    );
    let committed = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        let reply = txn.run_in(SpaceId::DEFAULT, &call, &kept).await.unwrap();
        assert_eq!(
            reply,
            Ok(oleaph_storage::Interpreted::Replied(b"ok".to_vec()))
        );
        txn.commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(committed, Transacted::Committed(Version::new(3)));
    let by = Some((shop, digest));
    assert_eq!(*shards.writers.lock(), [by.clone(), by], "both parts");
    assert_eq!(
        put_a_and_z(&Two::new(None)),
        Transacted::Committed(Version::new(3))
    );
    let plain = Two::new(None);
    let _committed = put_a_and_z(&plain);
    assert_eq!(*plain.writers.lock(), [None, None], "no app's");
}

#[test]
fn a_coordinator_gives_a_committee_longer_to_decide() {
    for (assurance, ttl) in [
        (Assurance::Cft, super::LOCK_TTL),
        (Assurance::Bft, super::BFT_LOCK_TTL),
    ] {
        let shards = Two {
            assurance,
            ..Two::new(None)
        };
        assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
        let millis = u64::try_from(ttl.as_millis()).unwrap();
        let deadline = Deadline::from_millis(millis);
        let deadlines = shards.deadlines.lock().clone();
        assert_eq!(deadlines, [deadline, deadline], "{assurance:?}");
    }
}

#[test]
fn every_shard_hears_a_commit() {
    let shards = Two::new(None);
    assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
    let decided = shards.decided.lock().clone();
    let first = Deadline::from_millis(20).next();
    let all = Moments::since(first).until(Deadline::from_millis(95));
    assert_eq!(
        decided,
        [
            (ShardId::FIRST, Decision::Commit(all)),
            (ShardId::new(2), Decision::Committed(COMMITTED.moment())),
        ],
        "past the last part, then as the primary committed"
    );
}

#[test]
fn a_committee_is_shown_what_a_decision_stands_on() {
    let second = ShardId::new(2);
    let bft = |refusing| Two {
        assurance: Assurance::Bft,
        ..Two::new(refusing)
    };
    let shards = bft(None);
    assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
    assert_eq!(
        *shards.proved.lock(),
        [
            (second, Progress::Prepared),
            (ShardId::FIRST, Progress::Decided),
        ],
        "the part to the primary, then the decision to the part"
    );
    let refused = bft(Some((ShardId::FIRST, Reply::Misrouted(held(second)))));
    assert_eq!(put_a_and_z(&refused), Transacted::Aborted);
    assert_eq!(
        *refused.proved.lock(),
        [(ShardId::FIRST, Progress::Decided)],
        "the primary aborts on nothing"
    );
    let crash = Two::new(None);
    let _committed = put_a_and_z(&crash);
    assert!(crash.proved.lock().is_empty(), "taken on word");
}

#[test]
fn a_shard_that_refused_to_prepare_is_not_told() {
    let second = ShardId::new(2);
    let conflict = Abort::Conflict {
        key: b"z".to_vec(),
        version: Version::new(2),
    };
    for refusal in [
        Reply::Misrouted(held(second)),
        Reply::Applied(Outcome::Aborted(conflict)),
    ] {
        let shards = Two::new(Some((second, refusal.clone())));
        assert_eq!(put_a_and_z(&shards), Transacted::Aborted, "{refusal:?}");
        let decided = shards.decided.lock().clone();
        let primary = [(ShardId::FIRST, Decision::Abort)];
        assert_eq!(decided, primary, "only the primary: {refusal:?}");
    }
}

#[test]
fn a_transaction_with_a_part_too_large_for_its_log_is_not_tried_again() {
    for shard in [ShardId::FIRST, ShardId::new(2)] {
        let shards = Two::new(Some((shard, Reply::TooLarge)));
        assert_eq!(put_a_and_z(&shards), Transacted::Rejected, "on {shard}");
        let decided = shards.decided.lock().clone();
        assert_eq!(
            decided.first(),
            Some(&(ShardId::FIRST, Decision::Abort)),
            "the parts that were prepared are let go: {shard}"
        );
        let batch = WriteBatch::new().put("a", "1").put("z", "1");
        let written = Direct::new(&shards).write(SpaceId::DEFAULT, batch);
        assert_eq!(
            written.now_or_never(),
            Some(Err(Error::TooLarge)),
            "on {shard}"
        );
    }
}

#[test]
fn a_shard_whose_rules_bar_a_part_tells_why() {
    for shard in [ShardId::FIRST, ShardId::new(2)] {
        for why in [Barred::Unallowed, Barred::Spent] {
            let barred = Reply::Applied(Outcome::Aborted(why.into()));
            let shards = Two::new(Some((shard, barred)));
            let came_out = put_a_and_z(&shards);
            assert_eq!(came_out, Transacted::Barred(why), "by {shard}");
            let batch = WriteBatch::new().put("a", "1").put("z", "1");
            let written = Direct::new(&shards).write(SpaceId::DEFAULT, batch);
            let refused = Err(Error::Refused(why.into()));
            assert_eq!(written.now_or_never(), Some(refused), "by {shard}");
        }
    }
}

#[test]
fn a_transaction_a_shard_could_never_hear_the_end_of_is_not_to_run_again() {
    let abort = Abort::Unheard(SpaceId::DEFAULT);
    let refusal = Reply::Applied(Outcome::Aborted(abort.clone()));
    let shards = Two::new(Some((ShardId::new(2), refusal)));
    let ended = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await?;
        txn.put(b"z", "2").await?;
        txn.try_commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(ended, Err(Error::Refused(abort)), "why, and not to try");
    assert_eq!(put_a_and_z(&shards), Transacted::Aborted, "or only that");
}

#[test]
fn a_part_prepared_beside_a_refused_one_is_told_to_abort() {
    let refusal = Reply::Misrouted(held(ShardId::FIRST));
    let shards = Two::new(Some((ShardId::FIRST, refusal)));
    assert_eq!(put_a_and_z(&shards), Transacted::Aborted);
    let decided = shards.decided.lock().clone();
    assert_eq!(
        decided,
        [
            (ShardId::FIRST, Decision::Abort),
            (ShardId::new(2), Decision::Abort),
        ],
        "every part goes out at once, and the one locked is released"
    );
}

#[test]
fn a_space_without_shards_is_refused() {
    let shards = Two::new(None);
    let other = SpaceId::new(3);
    let refused = async {
        let mut txn = Coordinator::new(&shards).begin(other);
        txn.put(b"a", "1").await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(refused, Err(Error::Unmapped(other)), "unmapped");
}

/// One shard, which answers a whole transaction and a decision on it as
/// told, and keeps what it was asked to commit.
struct Lone {
    whole: Reply,
    decided: Option<Reply>,
    asked: Mutex<Vec<Command>>,
}

impl Shards for Lone {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let Call::Propose(command) = call else {
            return Some(Reply::Begun {
                shard: held(shard),
                at: Version::new(1),
            });
        };
        let is_whole = matches!(command, Command::Whole(_));
        self.asked.lock().push(command);
        if is_whole {
            Some(self.whole.clone())
        } else {
            self.decided.clone()
        }
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

#[test]
fn a_change_to_a_graph_too_large_for_the_log_is_not_tried_again() {
    let shards = Lone {
        whole: Reply::TooLarge,
        decided: None,
        asked: Mutex::new(Vec::new()),
    };
    let ended = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await.unwrap();
        txn.settle_graph().await
    };
    assert_eq!(ended.now_or_never(), Some(Err(Error::TooLarge)));
}

#[test]
fn a_transaction_on_one_shard_commits_in_one_command() {
    let done = |outcome| Reply::Applied(outcome);
    let rolled_back = || done(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
    let conflict = Abort::Conflict {
        key: b"a".to_vec(),
        version: Version::new(2),
    };
    let shut = Abort::Held {
        by: TxnId::new(7),
        primary: Primary::new(SpaceId::DEFAULT, "a"),
        deadline: Deadline::from_millis(5),
    };
    let lost = || Reply::Failed("lost".into());
    let committed = Some(Transacted::Committed(Version::new(3)));
    // What the shard says, and what it says when asked to abort: how it
    // came out, why, and whether it had to be asked.
    for (whole, decided, out, why, asks) in [
        (
            done(Outcome::Decided(COMMITTED)),
            None,
            committed,
            None,
            false,
        ),
        (
            done(Outcome::Aborted(conflict.clone())),
            None,
            None,
            Some(conflict),
            false,
        ),
        (
            done(Outcome::Aborted(Barred::Spent.into())),
            None,
            None,
            Some(Barred::Spent.into()),
            false,
        ),
        (
            Reply::TooLarge,
            None,
            Some(Transacted::Rejected),
            None,
            false,
        ),
        (
            lost(),
            Some(done(Outcome::Decided(COMMITTED))),
            committed,
            None,
            true,
        ),
        (
            lost(),
            Some(rolled_back()),
            Some(Transacted::Aborted),
            None,
            true,
        ),
        (lost(), None, Some(Transacted::Unknown), None, true),
        (
            done(Outcome::Aborted(shut.clone())),
            Some(rolled_back()),
            None,
            Some(shut.clone()),
            true,
        ),
        (
            done(Outcome::Aborted(shut)),
            None,
            Some(Transacted::Unknown),
            None,
            true,
        ),
    ] {
        let shards = Lone {
            whole,
            decided,
            asked: Mutex::new(Vec::new()),
        };
        let ending = async {
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            txn.put(b"a", "1").await.unwrap();
            txn.settle().await
        };
        let (came_out, refusal) = match ending.now_or_never().unwrap() {
            super::Ending::Out(transacted) => (Some(transacted), None),
            super::Ending::Refused(abort) => (None, Some(abort)),
            super::Ending::InTheWay(..) => (None, None),
        };
        let asked = shards.asked.into_inner();
        assert_eq!((came_out, refusal), (out, why), "{asked:?}");
        // A lock in the way past its deadline is resolved as well.
        let aborts = asked.iter().filter(
            |command| matches!(command, Command::Decide(decide) if decide.id() == TxnId::new(1)),
        );
        assert_eq!(aborts.count(), usize::from(asks), "{asked:?}");
    }
}

#[test]
fn a_shard_of_another_space_is_misrouted() {
    let shards = Elsewhere;
    let misrouted = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await
    }
    .now_or_never()
    .unwrap();
    let held = Shard::whole(SpaceId::new(5), ShardId::FIRST);
    assert_eq!(
        misrouted,
        Err(Error::Misrouted(Box::new(held))),
        "another space"
    );
}

/// A shard that answers a begin as a shard of another space.
struct Elsewhere;

impl Shards for Elsewhere {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        Some(Reply::Begun {
            shard: Shard::whole(SpaceId::new(5), ShardId::FIRST),
            at: Version::new(1),
        })
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

#[test]
fn a_shard_that_did_not_answer_is_told() {
    let second = ShardId::new(2);
    let shards = Two::new(Some((second, Reply::Failed("lost".into()))));
    assert_eq!(put_a_and_z(&shards), Transacted::Aborted);
    let decided = shards.decided.lock().clone();
    let abort = Decision::Abort;
    assert_eq!(decided, [(ShardId::FIRST, abort), (second, abort)], "both");
}

/// The default space and `sp1`, crash fault tolerant, and `sp2`,
/// Byzantine fault tolerant, each one shard: shards 1, 3 and 4. It
/// records where each decision was told, and the primary it named.
#[derive(Default)]
struct Spaces {
    decided: Mutex<Vec<(ShardId, Decision, Primary)>>,
}

const CFT: SpaceId = SpaceId::new(1);
const BFT: SpaceId = SpaceId::new(2);

fn shard_of(space: SpaceId) -> Option<Shard> {
    let id = match space.get() {
        0 => ShardId::FIRST,
        1 => ShardId::new(3),
        2 => ShardId::new(4),
        _ => return None,
    };
    Some(Shard::whole(space, id))
}

impl Shards for Spaces {
    fn locate(&self, space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(shard_of(space)?.id())
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        let _known: Shard = shard_of(space)?;
        Some(if space == BFT {
            Assurance::Bft
        } else {
            Assurance::Cft
        })
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let space = SpaceId::new(match shard.get() {
            1 => 0,
            3 => 1,
            _ => 2,
        });
        Some(match call {
            Call::Begin => Reply::Begun {
                shard: shard_of(space)?,
                at: Version::new(1),
            },
            Call::Get { .. } => Reply::Value(None),
            Call::Latest(keys, _) => Reply::Values(Version::ZERO, vec![None; keys.len()]),
            Call::Propose(Command::Prepare(_)) => Reply::Applied(prepared_on(shard)),
            Call::Propose(Command::Decide(decide)) => {
                let told = (shard, decide.decision(), decide.primary().clone());
                self.decided.lock().push(told);
                Reply::Applied(Outcome::Decided(COMMITTED))
            }
            other @ (Call::Scan { .. }
            | Call::Stored(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::History(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Search(_)
            | Call::Words(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Query(_)
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Live(_)
            | Call::Readiness(_)
            | Call::Parting(_)
            | Call::Publish(_)
            | Call::Hearing(_)
            | Call::Within(..)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Share(_)
            | Call::Hold(_)
            | Call::Await { .. }
            | Call::Propose(_)
            | Call::Txn(..)
            | Call::Deliver(..)
            | Call::Grounded(..)
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Listed(..)
            | Call::Mails(_)
            | Call::Parcel { .. }
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. }) => Reply::Failed(format!("{other:?}")),
        })
    }

    fn now(&self) -> Deadline {
        Deadline::ZERO
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

/// Where `shards` were told the decision on a transaction, in turn.
fn told(shards: &Spaces) -> Vec<ShardId> {
    shards.decided.lock().iter().map(|(id, _, _)| *id).collect()
}

/// The primary the first decision named.
fn primary_of(shards: &Spaces) -> Primary {
    shards.decided.lock().first().unwrap().2.clone()
}

#[test]
fn a_transaction_is_decided_where_it_tells_something() {
    let shards = Spaces {
        decided: Mutex::new(Vec::new()),
    };
    let home = Primary::new(CFT, oleaph_storage::group::catalog());
    let ended = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await.unwrap();
        txn.tell_in(CFT, b"hello".to_vec()).await.unwrap();
        let long = vec![0; 1 << 21];
        let refused = txn.tell_in(CFT, long).await;
        assert_eq!(refused, Err(Error::TooLarge), "what it told before stays");
        txn.commit().await
    };
    let committed = Transacted::Committed(Version::new(3));
    assert_eq!(ended.now_or_never(), Some(committed));
    assert_eq!(
        primary_of(&shards),
        home,
        "though it writes elsewhere first"
    );
}

//= docs/cluster.md#transactions-across-spaces
//# One transaction may span spaces of the same kind freely.
#[test]
fn spaces_alike_mix_freely() {
    let shards = Spaces::default();
    let committed = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await.unwrap();
        txn.put_in(CFT, b"b", "2").await.unwrap();
        txn.commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(committed, Transacted::Committed(Version::new(3)), "commits");
    assert_eq!(told(&shards), [ShardId::FIRST, ShardId::new(3)], "both");
    let primary = Primary::new(SpaceId::DEFAULT, "a");
    assert_eq!(primary_of(&shards), primary, "the first write");
}

//= docs/cluster.md#transactions-across-spaces
//# To span a `cft` and a `bft` space, an operator allows that pair first, with
//# `mix <name> <name>`.
#[test]
fn assurances_mix_only_with_leave() {
    let shards = Spaces::default();
    let refused = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.put(b"a", "1").await.unwrap();
        txn.put_in(BFT, b"b", "2").await
    }
    .now_or_never()
    .unwrap();
    let mix = Mix::new(SpaceId::DEFAULT, BFT).unwrap();
    assert_eq!(refused, Err(Error::Unmixed(mix)), "no leave");
    let from_bft = async {
        let mut txn = Coordinator::new(&shards).begin(BFT);
        let _value = txn.get(b"b").await.unwrap();
        txn.delete_in(CFT, b"c").await
    }
    .now_or_never()
    .unwrap();
    let other = Mix::new(CFT, BFT).unwrap();
    assert_eq!(from_bft, Err(Error::Unmixed(other)), "either way");
    let wrong = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.admit(Mixed::given(other));
        txn.put(b"a", "1").await.unwrap();
        txn.put_in(BFT, b"b", "2").await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(wrong, Err(Error::Unmixed(mix)), "leave for another pair");
    assert!(shards.decided.lock().is_empty(), "nothing told");
}

//= docs/cluster.md#transactions-across-spaces
//# Such a transaction is decided on the `cft` side, so it is only as safe as
//# that side
#[test]
fn a_mixed_transaction_is_decided_on_the_cft_side() {
    let shards = Spaces::default();
    let mixed = Mixed::given(Mix::new(SpaceId::DEFAULT, BFT).unwrap());
    let committed = async {
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        txn.admit(mixed);
        txn.put_in(BFT, b"b", "2").await.unwrap();
        txn.put(b"a", "1").await.unwrap();
        txn.commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(committed, Transacted::Committed(Version::new(3)), "commits");
    assert_eq!(
        told(&shards),
        [ShardId::FIRST, ShardId::new(4)],
        "cft first"
    );
    assert_eq!(
        primary_of(&shards),
        Primary::new(SpaceId::DEFAULT, "a"),
        "its write"
    );

    let read = Spaces::default();
    let reading = async {
        let mut txn = Coordinator::new(&read).begin(SpaceId::DEFAULT);
        txn.admit(mixed);
        let _value = txn.get(b"a").await.unwrap();
        txn.put_in(BFT, b"b", "2").await.unwrap();
        txn.commit().await
    }
    .now_or_never()
    .unwrap();
    assert_eq!(reading, Transacted::Committed(Version::new(3)), "commits");
    assert_eq!(told(&read), [ShardId::FIRST, ShardId::new(4)], "cft first");
    assert_eq!(
        primary_of(&read),
        Primary::new(SpaceId::DEFAULT, ""),
        "where it read"
    );
}
