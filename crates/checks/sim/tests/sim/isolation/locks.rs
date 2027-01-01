//! Locks a coordinator of a transaction across shards left behind: they
//! hold writes and a split back until their deadline passes, and then
//! whoever runs into them, or settling, resolves them at the primary. Long
//! after, the decisions are forgotten.
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use oleaph_client::{
    Call, Collected, Collector, Coordinator, Direct, Next, Reply, Shards as _, Transacted,
};
use oleaph_consensus::Transaction as _;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_sim::{Cluster, Faults, Holdings, Outcome};
use oleaph_storage::{
    Answer, Command, Deadline, Decide, Decision, Draft, Lifetime, Moments, Outcome as Applied,
    Outline, Prepare, Primary, Script, WriteBatch,
};
use openraft_rt_sim::SimRuntime;

/// Longer than a coordinator means to take over a transaction.
const PAST_THE_DEADLINE: Duration = Duration::from_secs(6);

/// A settled cluster that holds `a = 1` on the first shard and `z = 1` on
/// the second.
async fn cluster(seed: u64) -> Cluster {
    let mut cluster = Cluster::start(seed, 3, Faults::default()).expect("start");
    cluster.settle().await.expect("settle");
    let opening = WriteBatch::new().put("a", "1").put("z", "1");
    assert_eq!(cluster.write(opening).await, Outcome::Acked, "opened");
    assert_eq!(cluster.split(b"m").await, Outcome::Acked, "split");
    cluster.settle().await.expect("settle");
    assert!(cluster.unlocked(), "nothing prepared yet");
    cluster
}

/// Writes `value` to `a` and `z` in one transaction across both shards.
async fn put_both(cluster: &Cluster, value: &str) -> Transacted {
    let mut txn = Coordinator::new(cluster).begin(SpaceId::DEFAULT);
    for key in [b"a", b"z"] {
        if txn.put(key, value).await.is_err() {
            return Transacted::Rejected;
        }
    }
    txn.commit().await
}

/// Reads `a` and writes `z` in one transaction across both shards.
async fn read_a_write_z(cluster: &Cluster) -> Transacted {
    let mut txn = Coordinator::new(cluster).begin(SpaceId::DEFAULT);
    if txn.get(b"a").await.is_err() || txn.put(b"z", "3").await.is_err() {
        return Transacted::Rejected;
    }
    txn.commit().await
}

/// Starts a transaction that writes `a` and `z`, whose coordinator stops
/// once it prepared the part of the first shard alone.
async fn abandon(cluster: &Cluster) {
    let (shard, prepare) = prepares(cluster).await.remove(0);
    let _at: Moments = prepare_on(cluster, shard, prepare).await;
    assert!(!cluster.unlocked(), "its first part stays prepared");
}

/// The values of `a` and `z` on a replica.
type Values = (Option<Vec<u8>>, Option<Vec<u8>>);

/// The values of `a` and `z` on every replica.
fn values(cluster: &Cluster) -> Vec<Values> {
    cluster
        .states()
        .expect("replicas read")
        .values()
        .map(|holdings| {
            let get = |key: &[u8]| holdings.get(key).as_deref().map(<[u8]>::to_vec);
            (get(b"a"), get(b"z"))
        })
        .collect()
}

#[test]
fn a_coordinator_tells_every_shard() {
    SimRuntime::with_seed(31).block_on(async {
        let cluster = cluster(31).await;
        let moved = put_both(&cluster, "0").await;
        assert!(matches!(moved, Transacted::Committed(_)), "{moved:?}");
        assert!(cluster.unlocked(), "every shard was told");
        cluster.shutdown().expect("shutdown");
    });
}

#[test]
fn a_transaction_across_shards_reads_a_value_that_expires() {
    SimRuntime::with_seed(39).block_on(async {
        let cluster = cluster(39).await;
        let in_a_minute = cluster.now().after(Duration::from_secs(60));
        let session = WriteBatch::new().put_for("a", "2", Lifetime::Until(in_a_minute));
        assert_eq!(cluster.write(session).await, Outcome::Acked, "a expires");
        let moved = read_a_write_z(&cluster).await;
        assert!(matches!(moved, Transacted::Committed(_)), "{moved:?}");
        assert!(cluster.unlocked(), "every shard was told");
        cluster.shutdown().expect("shutdown");
    });
}

#[test]
fn a_lock_left_behind_holds_a_split_back_until_settling_resolves_it() {
    SimRuntime::with_seed(32).block_on(async {
        let mut cluster = cluster(32).await;
        abandon(&cluster).await;
        assert_eq!(cluster.split(b"c").await, Outcome::Rejected, "held back");
        cluster.settle().await.expect("settle");
        assert!(cluster.unlocked(), "resolved");
        let one = Some(b"1".to_vec());
        for value in values(&cluster) {
            assert_eq!(value, (one.clone(), one.clone()), "aborted, never decided");
        }
        assert_eq!(cluster.split(b"c").await, Outcome::Acked, "then splits");
        cluster.shutdown().expect("shutdown");
    });
}

//= docs/architecture.md#transactions
//# If there is no decision yet, the primary aborts the transaction.
#[test]
fn whoever_runs_into_a_lock_past_its_deadline_resolves_it() {
    SimRuntime::with_seed(33).block_on(async {
        let cluster = cluster(33).await;
        abandon(&cluster).await;
        let write = || cluster.write(WriteBatch::new().put("a", "3"));
        assert_eq!(write().await, Outcome::Rejected, "held back");
        let across = || read_a_write_z(&cluster);
        assert_eq!(across().await, Transacted::Aborted, "held back");
        assert!(!cluster.unlocked(), "not before the deadline");
        SimRuntime::sleep(PAST_THE_DEADLINE).await;
        assert_eq!(write().await, Outcome::Acked, "a write resolves it");
        assert!(cluster.unlocked(), "resolved");

        abandon(&cluster).await;
        SimRuntime::sleep(PAST_THE_DEADLINE).await;
        assert_eq!(across().await, Transacted::Aborted, "in the way");
        assert!(cluster.unlocked(), "a coordinator resolves it");

        abandon(&cluster).await;
        SimRuntime::sleep(PAST_THE_DEADLINE).await;
        let reads = cluster
            .transact(|txn| {
                let _a = txn.get(b"a")?;
                txn.put(b"b", "1");
                Ok(())
            })
            .await;
        assert_eq!(reads, Transacted::Aborted, "in the way");
        assert!(cluster.unlocked(), "a transaction on one shard resolves it");
        let three = (Some(b"3".to_vec()), Some(b"1".to_vec()));
        for value in values(&cluster) {
            assert_eq!(value, three, "only the write after the deadline");
        }
        cluster.shutdown().expect("shutdown");
    });
}

#[test]
fn a_command_on_one_shard_waits_a_lock_out_and_resolves_it() {
    SimRuntime::with_seed(34).block_on(async {
        let mut cluster = cluster(34).await;
        abandon(&cluster).await;
        let direct = Direct::new(&cluster);
        let written = direct
            .write(SpaceId::DEFAULT, WriteBatch::new().put("a", "3"))
            .await;
        assert!(written.is_ok(), "a write waits it out: {written:?}");
        assert!(cluster.unlocked(), "and resolves it");

        abandon(&cluster).await;
        let changed = direct
            .change(SpaceId::DEFAULT, b"a", |held| {
                (Next::Put(b"4".to_vec()), held.map(<[u8]>::to_vec))
            })
            .await;
        assert_eq!(changed, Ok(Some(b"3".to_vec())), "a change waits it out");
        assert!(cluster.unlocked(), "and resolves it");

        abandon(&cluster).await;
        let ran = direct
            .run(SpaceId::DEFAULT, Script::new().append("a", "5"))
            .await;
        assert_eq!(ran, Ok(vec![Answer::Integer(2)]), "a script waits it out");
        assert!(cluster.unlocked(), "and resolves it");
        cluster.settle().await.expect("settle");
        let last = (Some(b"45".to_vec()), Some(b"1".to_vec()));
        for value in values(&cluster) {
            assert_eq!(value, last, "only the commands' writes");
        }
        cluster.shutdown().expect("shutdown");
    });
}

/// How many decisions on transactions across shards the replicas keep.
fn decisions(cluster: &Cluster) -> usize {
    cluster
        .states()
        .expect("replicas read")
        .values()
        .flat_map(Holdings::shards)
        .map(|state| state.kv().decisions().count())
        .sum()
}

//= docs/architecture.md#transactions
//# Once all shards refuse, they delete the decisions from before that point.
#[test]
fn decisions_long_past_their_deadline_are_forgotten() {
    SimRuntime::with_seed(34).block_on(async {
        let mut cluster = cluster(34).await;
        let moved = put_both(&cluster, "0").await;
        assert!(matches!(moved, Transacted::Committed(_)), "{moved:?}");
        abandon(&cluster).await;
        assert!(decisions(&cluster) > 0, "kept while it may be asked");
        assert_eq!(
            Collector::new(&cluster).collect(Duration::ZERO).await,
            Collected::Forgotten,
            "nothing to forget yet"
        );
        assert!(decisions(&cluster) > 0, "still kept");
        SimRuntime::sleep(2 * PAST_THE_DEADLINE).await;
        assert_eq!(
            Collector::new(&cluster)
                .collect(Duration::from_secs(1))
                .await,
            Collected::Forgotten,
            "collected"
        );
        assert!(cluster.unlocked(), "the lock left behind was resolved");
        cluster.settle().await.expect("settle");
        assert_eq!(decisions(&cluster), 0, "forgotten on every replica");
        let committed = (Some(b"0".to_vec()), Some(b"0".to_vec()));
        for value in values(&cluster) {
            assert_eq!(value, committed, "the commit stands, the abandoned one not");
        }
        let again = put_both(&cluster, "4").await;
        assert!(matches!(again, Transacted::Committed(_)), "{again:?}");
        cluster.shutdown().expect("shutdown");
    });
}

/// The shard that holds `z`.
fn second(cluster: &Cluster) -> ShardId {
    cluster
        .shards()
        .into_iter()
        .find(|shard| shard.keys().contains(b"z"))
        .expect("the second shard")
        .id()
}

/// Proposes `command` on `shard`'s leader: how it applied.
async fn propose(cluster: &Cluster, shard: ShardId, command: Command) -> Applied {
    match cluster.call(shard, Call::Propose(command)).await {
        Some(Reply::Applied(applied)) => applied,
        other => panic!("{shard}: {other:?}"),
    }
}

/// The parts of a transaction that writes `a = 2` and `z = 2`, decided on
/// the first shard, each with the shard to prepare it on, the first
/// shard's first.
async fn prepares(cluster: &Cluster) -> Vec<(ShardId, Prepare)> {
    let shards = [ShardId::FIRST, second(cluster)];
    let id = cluster.next_txn();
    let deadline = Deadline::from_millis(cluster.now().millis().saturating_add(5000));
    let mut parts = Vec::new();
    for (shard, key) in shards.into_iter().zip([b"a", b"z"]) {
        let Some(Reply::Begun { at, .. }) = cluster.call(shard, Call::Begin).await else {
            panic!("{shard} begins");
        };
        let mut draft = Draft::new(at);
        draft.put(key, "2");
        parts.push((shard, draft.into_part(SpaceId::DEFAULT)));
    }
    let outline = Outline::of(
        parts
            .iter()
            .map(|(_, part)| part.digest().expect("a small part")),
    )
    .expect("some parts");
    let prepare = |part| {
        let primary = Primary::new(SpaceId::DEFAULT, "a");
        Prepare::new(id, primary, deadline, outline.clone(), part)
    };
    parts
        .into_iter()
        .map(|(shard, part)| (shard, prepare(part)))
        .collect()
}

/// Prepares a part on `shard`: the moments it may commit at.
async fn prepare_on(cluster: &Cluster, shard: ShardId, prepare: Prepare) -> Moments {
    let prepared = propose(cluster, shard, Command::Prepare(prepare)).await;
    let Applied::Prepared { moments, .. } = prepared else {
        panic!("{shard}: {prepared:?}");
    };
    moments
}

/// Writes `a = 2` and `z = 2` in a transaction across both shards whose
/// coordinator stops right after the commit point: the primary, the first
/// shard, committed it, and the second shard still holds its part locked.
async fn commit_on_the_primary_only(cluster: &Cluster) {
    let parts = prepares(cluster).await;
    let (id, deadline) = parts
        .first()
        .map(|(_, prepare)| (prepare.id(), prepare.deadline()))
        .expect("some parts");
    let mut all = Moments::since(Deadline::ZERO);
    for (shard, prepare) in parts {
        all = all.and(prepare_on(cluster, shard, prepare).await);
    }
    let decide = Decide::new(
        id,
        Primary::new(SpaceId::DEFAULT, "a"),
        deadline,
        Decision::Commit(all),
    );
    let committed = propose(cluster, ShardId::FIRST, Command::Decide(decide)).await;
    assert!(matches!(committed, Applied::Decided(_)), "{committed:?}");
}

#[test]
fn a_read_only_transaction_does_not_see_half_of_one_across_shards() {
    SimRuntime::with_seed(35).block_on(async {
        let cluster = cluster(35).await;
        commit_on_the_primary_only(&cluster).await;
        // A second transaction reads what the first wrote on the first
        // shard, and writes `y` on the second.
        let mut txn = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        assert_eq!(txn.get(b"a").await.expect("a"), Some(b"2".to_vec()), "a");
        txn.put(b"y", "after").await.expect("y");
        let after = txn.commit().await;
        assert!(matches!(after, Transacted::Committed(_)), "{after:?}");
        // Seeing `y` but not `z` puts this read after the second
        // transaction, which comes after the first, and before the first.
        let mut seen = None;
        let read = cluster
            .transact_in(second(&cluster), |reader| {
                seen = Some((reader.get(b"y")?, reader.get(b"z")?));
                Ok(())
            })
            .await;
        let skewed = Some((Some(b"after".to_vec()), Some(b"1".to_vec())));
        assert!(
            !(matches!(read, Transacted::Committed(_)) && seen == skewed),
            "read skew: {read:?} saw {seen:?}"
        );
        cluster.shutdown().expect("shutdown");
    });
}
