//! How long a shard answers no write once one of its replicas is gone.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use futures_util::future::{join, join_all};
use oleaph_raft::NodeId;
use oleaph_raft::rt::{AsyncRuntime as _, Instant as _};
use oleaph_sim::{Cluster, Faults, Outcome, each_seed, seeds};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::{SimInstant, SimRuntime};

/// The longest that a follower waits for its leader.
const PATIENCE: Duration = Duration::from_millis(300);
/// The longest until those that split the votes ask for them again: two
/// heartbeats.
const AGAIN: Duration = Duration::from_millis(100);
/// More than an election and a write take on this network.
const TALK: Duration = Duration::from_millis(15);

/// Which replica goes.
#[derive(Debug, Clone, Copy)]
enum Gone {
    Leader,
    Follower,
}

/// What the shard does meanwhile.
#[derive(Debug, Clone, Copy)]
enum Load {
    /// Every replica has all that the leader has.
    Idle,
    /// Some have more than others.
    Writes,
}

/// A network within one place, where nothing is lost.
fn near() -> Faults {
    let mut faults = Faults::default();
    faults.min_delay = Duration::from_micros(100);
    faults.max_delay = Duration::from_millis(1);
    faults.loss_per_mille = 0;
    faults.duplicate_per_mille = 0;
    faults
}

/// Cuts a replica of `size` off, and says how long after that the others
/// first answer a write.
fn standstill(seed: u64, size: u64, gone: Gone, load: Load) -> Duration {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = Cluster::start(seed, size, near()).unwrap();
        for key in 0..20_u8 {
            let batch = WriteBatch::new().put([key], "value");
            assert_eq!(cluster.write(batch).await, Outcome::Acked, "a write");
        }
        // Where between two heartbeats it goes is left to chance.
        SimRuntime::sleep(Duration::from_micros(seed.wrapping_mul(7919) % 50_000)).await;
        let leader = cluster.leader().unwrap();
        let id = match gone {
            Gone::Leader => leader,
            Gone::Follower => *others(&cluster, leader).first().unwrap(),
        };
        let writes = match load {
            Load::Idle => 0..0_u8,
            Load::Writes => 0..30_u8,
        };
        let writes = join_all(writes.map(|key| written(&cluster, leader, key)));
        let wait = async {
            SimRuntime::sleep(Duration::from_millis(3)).await;
            cluster.isolate(id);
            let since = SimInstant::now();
            until_answered(&cluster, &others(&cluster, id)).await;
            since.elapsed()
        };
        let (_answers, waited) = join(writes, wait).await;
        cluster.shutdown().unwrap();
        waited
    })
}

/// Has `leader` write `key`, each a little later than the one before.
async fn written(cluster: &Cluster, leader: NodeId, key: u8) -> bool {
    SimRuntime::sleep(Duration::from_micros(u64::from(key) * 100)).await;
    answered(cluster, leader, key).await
}

fn others(cluster: &Cluster, id: NodeId) -> Vec<NodeId> {
    let mut nodes = cluster.up();
    nodes.retain(|&node| node != id);
    nodes
}

/// Whether `node` answers a write.
async fn answered(cluster: &Cluster, node: NodeId, key: u8) -> bool {
    let batch = WriteBatch::new().put([key], "value");
    cluster.write_to(node, batch).await == Outcome::Acked
}

/// Asks `nodes` in turn, until one answers a write.
async fn until_answered(cluster: &Cluster, nodes: &[NodeId]) {
    for &node in nodes.iter().cycle() {
        if answered(cluster, node, 0).await {
            return;
        }
        SimRuntime::sleep(Duration::from_millis(1)).await;
    }
}

/// How long each of `runs` runs stood still, the shortest first.
fn standstills(runs: u64, size: u64, gone: Gone, load: Load) -> Vec<Duration> {
    let seeds = seeds(runs, &[]).unwrap();
    let mut all = each_seed(&seeds, |seed| standstill(seed, size, gone, load)).unwrap();
    all.sort_unstable();
    all
}

/// The longest until a new leader answers, if the votes were split `splits`
/// times.
const fn after_splits(splits: u32) -> Duration {
    PATIENCE
        .saturating_add(AGAIN.saturating_mul(splits))
        .saturating_add(TALK)
}

//= docs/cluster.md#what-a-failure-costs
//# until another leads: in tests, mostly within 0.3 seconds
/// A new leader needs a majority that stopped waiting for the old one, and
/// one of these has all that was answered.
#[test]
fn a_shard_whose_leader_goes_answers_again_once_a_follower_would_wait_no_longer() {
    for (size, load) in [
        (3, Load::Idle),
        (3, Load::Writes),
        (5, Load::Idle),
        (5, Load::Writes),
    ] {
        let all = standstills(30, size, Gone::Leader, load);
        // Two may still stand at once and split the votes, seldom, and again
        // as they ask once more: that took one run in two hundred.
        for (one_in, splits) in [(20, 0), (50, 1)] {
            let longest = *all.iter().rev().nth(all.len().div_ceil(one_in)).unwrap();
            assert!(
                longest <= after_splits(splits),
                "{size} replicas, {load:?}: {longest:?}"
            );
        }
        let last = *all.last().unwrap();
        assert!(
            last <= after_splits(3),
            "{size} replicas, {load:?}: {last:?}"
        );
    }
}

//= docs/cluster.md#what-a-failure-costs
//# a node that leads no shard
#[test]
fn a_shard_goes_on_when_a_follower_goes() {
    let all = standstills(30, 3, Gone::Follower, Load::Writes);
    let longest = *all.last().unwrap();
    assert!(longest <= TALK, "{longest:?}");
}
