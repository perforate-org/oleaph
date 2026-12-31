//! How long a shard answers no write once one of its replicas is gone.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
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
        let writes = async {
            if matches!(load, Load::Writes) {
                let _answers: Vec<bool> = join_all((0..30).map(|key: u8| {
                    let cluster = &cluster;
                    async move {
                        SimRuntime::sleep(Duration::from_micros(u64::from(key) * 100)).await;
                        answered(cluster, Some(leader), key).await
                    }
                }))
                .await;
            }
        };
        let wait = async {
            SimRuntime::sleep(Duration::from_millis(3)).await;
            cluster.isolate(id);
            let since = SimInstant::now();
            until_answered(&cluster, &others(&cluster, id)).await;
            since.elapsed()
        };
        let (_done, waited) = join(writes, wait).await;
        cluster.shutdown().unwrap();
        waited
    })
}

fn others(cluster: &Cluster, id: NodeId) -> Vec<NodeId> {
    let mut nodes = cluster.up();
    nodes.retain(|&node| node != id);
    nodes
}

/// Whether `node` answers a write.
async fn answered(cluster: &Cluster, node: Option<NodeId>, key: u8) -> bool {
    let batch = WriteBatch::new().put([key], "value");
    cluster.write_to(node.unwrap(), batch).await == Outcome::Acked
}

/// Asks `nodes` in turn, until one answers a write.
async fn until_answered(cluster: &Cluster, nodes: &[NodeId]) {
    for &node in nodes.iter().cycle() {
        if answered(cluster, Some(node), 0).await {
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

fn show(size: u64, gone: Gone, load: Load) {
    let all = standstills(100, size, gone, load);
    let at = |p: usize| all[all.len() * p / 100];
    eprintln!("{size} {gone:?} {load:?}: {:?} {:?} {:?} {:?} {:?}", at(50), at(90), at(95), at(99), all.last());
}
#[test]
fn p1() { show(3, Gone::Leader, Load::Writes); }
#[test]
fn p2() { show(3, Gone::Leader, Load::Idle); }
#[test]
fn p3() { show(5, Gone::Leader, Load::Writes); }
#[test]
fn p4() { show(5, Gone::Leader, Load::Idle); }
#[test]
fn p5() { show(3, Gone::Follower, Load::Writes); }
