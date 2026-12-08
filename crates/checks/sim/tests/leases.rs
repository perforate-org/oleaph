//! Lease reads: a leader reads with no message to the others while a
//! quorum answered it lately, and no leader cut off from the others reads
//! past the moment another could be elected.
#![expect(
    clippy::expect_used,
    reason = "test code: a failure should panic with context"
)]
use std::time::Duration;

use oleaph_raft::NodeId;
use oleaph_raft::openraft::AsyncRuntime as _;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::SimRuntime;

/// How many times the leader is cut off.
const ROUNDS: u64 = 4;
/// How many writes and reads each time, a gap apart.
const STEPS: u64 = 24;
const GAP: Duration = Duration::from_millis(25);

/// Whether the replica on `id` reads every key of `keys`; `None` when it
/// does not read.
async fn reads_all(cluster: &Cluster, id: NodeId, keys: &[Vec<u8>]) -> Option<bool> {
    cluster
        .read_on(id, |kv| {
            let latest = kv.latest();
            keys.iter()
                .all(|key| latest.get(key).ok().flatten().is_some())
        })
        .await
}

/// Writes `key` through some node other than `cut` that leads; whether
/// one acknowledged it.
async fn write_elsewhere(cluster: &Cluster, cut: NodeId, key: &[u8]) -> bool {
    for id in cluster.ids().into_iter().filter(|id| *id != cut) {
        let batch = WriteBatch::new().put(key.to_vec(), b"v".to_vec());
        if cluster.write_to(id, batch).await == Outcome::Acked {
            return true;
        }
    }
    false
}

/// What the cut-off leaders' reads came to.
#[derive(Debug, Default)]
struct Reads {
    /// Reads answered, by the lease alone.
    by_lease: u32,
    /// Reads refused: the lease ran out, and no quorum answered.
    refused: u32,
}

/// Cuts the leader off for a round of `STEPS` writes through the others
/// and reads on it, keeping the keys acknowledged in `written`.
async fn cut_off(cluster: &Cluster, round: u64, written: &mut Vec<Vec<u8>>, reads: &mut Reads) {
    let cut = cluster.leader().expect("a leader");
    // Only the leader reads, each replica answering for itself.
    for id in cluster.ids() {
        let read = reads_all(cluster, id, written).await;
        assert_eq!(
            read.is_some(),
            id == cut,
            "round {round}: {id} read {read:?}"
        );
    }
    cluster.isolate(cut);
    for step in 0..STEPS {
        SimRuntime::sleep(GAP).await;
        // A write through any other node that leads by now.
        let key = format!("key-{round}-{step}").into_bytes();
        if write_elsewhere(cluster, cut, &key).await {
            written.push(key);
        }
        // Whatever the cut-off leader reads holds every write
        // acknowledged before the read began.
        match reads_all(cluster, cut, written).await {
            Some(all) => {
                assert!(all, "round {round}, step {step}: {cut} missed a write");
                reads.by_lease = reads.by_lease.saturating_add(1);
            }
            None => reads.refused = reads.refused.saturating_add(1),
        }
    }
    cluster.heal();
}

#[test]
fn a_leader_cut_off_reads_by_its_lease_and_never_misses_a_write() {
    SimRuntime::with_seed(71).block_on(async {
        let mut cluster = Cluster::start(71, 3, Faults::default())
            .await
            .expect("start");
        cluster.settle().await.expect("settle");
        let mut written = Vec::new();
        let mut reads = Reads::default();
        for round in 0..ROUNDS {
            cut_off(&cluster, round, &mut written, &mut reads).await;
            cluster.settle().await.expect("settle");
        }
        assert!(reads.by_lease > 0, "read by its lease alone: {reads:?}");
        assert!(reads.refused > 0, "and not once it ran out: {reads:?}");
        assert!(!written.is_empty(), "the others wrote meanwhile");
        cluster.shutdown().await.expect("shutdown");
    });
}
