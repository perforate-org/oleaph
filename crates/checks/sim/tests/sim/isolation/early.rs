//! Transactions across shards whose client is answered before the shard
//! that is not the primary is told, under faults: a write appends one
//! element to a list on each shard. What the same client does next finds
//! that element on whichever shard, and no lock of its own in the way.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test code: counts that stay small"
)]

use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{Coordinator, Direct, Transacted};
use oleaph_history::Element;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults, Rng, each_seed};
use openraft_rt_sim::SimRuntime;

use super::glance::{LISTS, is_beside};
use super::{decode, encode, key, split};

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 40;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

/// Appends `element` to each list, in one transaction.
async fn append(cluster: &Arc<Cluster>, element: Element) -> Transacted {
    let mut txn = Coordinator::new(cluster).begin(SpaceId::DEFAULT);
    for list in LISTS.map(key) {
        let Ok(value) = txn.get(&list).await else {
            return Transacted::Rejected;
        };
        let mut elements = decode(value.as_deref());
        elements.push(element);
        if txn.put(&list, encode(&elements)).await.is_err() {
            return Transacted::Rejected;
        }
    }
    txn.commit().await
}

/// Reads each list, which `element` was appended to.
async fn reads_back(cluster: &Cluster, element: Element) {
    for list in LISTS.map(key) {
        let read = Direct::new(cluster).get(SpaceId::DEFAULT, &list);
        // A shard without a leader answers nobody.
        if let Ok(value) = read.await {
            let found = decode(value.as_deref());
            assert!(found.contains(&element), "{element:?} is not in {found:?}");
        }
    }
}

/// What came of the write before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// It committed, on a network that is whole: its shards get told.
    Committed,
    /// It may have left a lock behind.
    Else,
}

/// How many writes committed, and how many of them were answered while a
/// shard was not told yet.
#[derive(Debug, Clone, Copy, Default)]
struct Count {
    committed: u64,
    early: u64,
}

impl Count {
    /// Appends `element`, and at times reads it at once: what came of it,
    /// after what came of the write `before`.
    async fn step(
        &mut self,
        cluster: &Arc<Cluster>,
        rng: &mut Rng,
        (element, before): (Element, Before),
    ) -> Before {
        let ended = append(cluster, element).await;
        assert!(
            before == Before::Else || !matches!(ended, Transacted::Aborted),
            "its own lock stops {element:?}"
        );
        if !matches!(ended, Transacted::Committed(_)) {
            return Before::Else;
        }
        self.committed += 1;
        match rng.below(3) {
            0 => {
                let second = cluster.shards().last().expect("two shards").id();
                self.early += u64::from(is_beside(cluster, second).await);
            }
            1 => reads_back(cluster, element).await,
            // The next write may follow at once.
            _ => {}
        }
        Before::Committed
    }
}

fn run(seed: u64) -> Count {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let _shards = split(&mut cluster).await;
        let mut cluster = Arc::new(cluster);
        let mut count = Count::default();
        let mut before = Before::Else;
        for step in 0..STEPS {
            match rng.below(100) {
                0..5 => {
                    let _cut = cluster.leader().map(|id| cluster.isolate(id));
                    before = Before::Else;
                }
                5..20 => cluster.heal(),
                _ => {
                    let write = (Element::new(step), before);
                    before = count.step(&cluster, &mut rng, write).await;
                }
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        cluster.heal();
        // What still tells a shard holds the cluster, too.
        let mut left = 600;
        while Arc::get_mut(&mut cluster).is_none() {
            assert!(left > 0, "seed {seed}: a shard is never told");
            left -= 1;
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        let mut cluster = Arc::into_inner(cluster).unwrap();
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        cluster.shutdown().unwrap();
        count
    })
}

//= docs/cluster.md#durability
//# the leader's log holds it
#[test]
fn a_client_answered_early_sees_what_it_wrote() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, run).expect("every seed's run");
    let count = u64::try_from(runs.len()).unwrap();
    let committed: u64 = runs.iter().map(|run| run.committed).sum();
    let early: u64 = runs.iter().map(|run| run.early).sum();
    assert!(committed > 10 * count, "writes commit: {committed}");
    assert!(early > count, "answered early: {early} in {count} runs");
}
