//! Nodes change to another release one after the other, and back, while clients
//! write: every replica of a shard ends with the same state, and no write that
//! was acknowledged is lost. What `specs/levels` says of one shard, for a
//! cluster.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeSet;
use std::time::Duration;

use oleaph_levels::{Course, Release, Step};
use oleaph_raft::NodeId;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::{Cluster, Faults, Outcome, Rng, SimError, each_seed};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::SimRuntime;

const FIRST: Course = Course::first(Release::OURS);

const SEEDS: u64 = 6;

/// A cluster whose clients write, and what it acknowledged.
struct Run {
    cluster: Cluster,
    rng: Rng,
    acked: BTreeSet<Vec<u8>>,
    sent: u64,
}

impl Run {
    fn new(seed: u64) -> Self {
        Self {
            cluster: Cluster::start(seed, 3, Faults::default()).unwrap(),
            rng: Rng::new(seed),
            acked: BTreeSet::new(),
            sent: 0,
        }
    }

    /// Writes some keys, each once.
    async fn write(&mut self) {
        for _ in 0..self.rng.below(12) {
            self.sent = self.sent.checked_add(1).unwrap();
            let key = format!("{:02}-{}", self.rng.below(100), self.sent).into_bytes();
            let batch = WriteBatch::new().put(key.clone(), "1");
            if self.cluster.write(batch).await == Outcome::Acked {
                let _new: bool = self.acked.insert(key);
            }
        }
    }

    /// Starts each node again as one of `release`, one after the other.
    async fn change(&mut self, release: Release) {
        for id in self.cluster.ids() {
            self.write().await;
            self.cluster.crash(id).unwrap();
            self.write().await;
            self.cluster.give(id, release);
            self.cluster.restart(id).unwrap();
            self.cluster.settle().await.unwrap();
        }
    }

    /// Has every shard take `course`.
    async fn head(&self, course: Course) {
        let shards = self.cluster.shards().len();
        for _ in 0..20 {
            // The meta shard is no shard of a space.
            if self.cluster.head(course).await.len() > shards {
                return;
            }
        }
        panic!("a shard did not take {course:?}");
    }

    /// Waits until the disk of every node holds every shard on `course`.
    async fn image(&self, course: Course) {
        for id in self.cluster.ids() {
            let mut tries = 0..200;
            while self
                .cluster
                .imaged(id)
                .values()
                .any(|held| *held != Some(course))
            {
                assert!(tries.next().is_some(), "{id} never wrote one at {course:?}");
                SimRuntime::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    /// Every node holds all that was acknowledged, each replica the same.
    async fn done(mut self) {
        self.cluster.settle().await.unwrap();
        for (id, holdings) in self.cluster.states().unwrap() {
            let lost: Vec<_> = self
                .acked
                .iter()
                .filter(|key| holdings.get(key).is_none())
                .collect();
            assert!(lost.is_empty(), "{id} lost {lost:?}");
        }
        self.cluster.shutdown().unwrap();
    }
}

fn each(run: impl Fn(Run) -> std::pin::Pin<Box<dyn Future<Output = ()>>> + Sync) {
    let seeds: Vec<u64> = oleaph_sim::seeds(SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, |seed| {
        SimRuntime::with_seed(seed).block_on(async { run(Run::new(seed)).await });
    });
    drop(runs.unwrap_or_else(|failed| std::panic::resume_unwind(failed)));
}

//= docs/cluster.md#levels
//# After `level lower`, a node can go back to the release before once its disk
//# holds the shards as they are since.
//= docs/cluster.md#levels
//# It never does a command otherwise than the others.
#[test]
fn a_cluster_goes_to_another_release_and_back_while_clients_write() {
    let next = Release::of(FIRST.level().next());
    each(|mut run| {
        Box::pin(async move {
            run.change(next).await;
            assert_eq!(run.cluster.split(b"5").await, Outcome::Acked);
            let raised = FIRST.then(Step::Raise).unwrap();
            run.head(raised).await;
            run.write().await;
            let lowered = raised.then(Step::Lower).unwrap();
            run.head(lowered).await;
            run.write().await;
            run.image(lowered).await;
            run.change(Release::OURS).await;
            run.done().await;
        })
    });
}

//= docs/cluster.md#levels
//# A node whose release does not know the level of a shard stops its replica
//# there, and goes on with it once its release does.
#[test]
fn a_node_of_the_release_before_waits_and_goes_on_once_it_runs_the_next() {
    let next = Release::of(FIRST.level().next());
    each(|mut run| {
        Box::pin(async move {
            run.change(next).await;
            let id = NodeId::new(run.rng.below(3).checked_add(1).unwrap());
            run.cluster.crash(id).unwrap();
            run.cluster.give(id, Release::OURS);
            run.cluster.restart(id).unwrap();
            run.head(FIRST.then(Step::Raise).unwrap()).await;
            run.write().await;
            let on = run.cluster.imaged(id);
            assert!(
                on.values()
                    .all(|held| held.is_none_or(|held| held == FIRST)),
                "{on:?}"
            );
            SimRuntime::sleep(Duration::from_secs(2)).await;
            // It stopped before the entry, and says so.
            let stopped = run.cluster.crash(id);
            assert!(
                matches!(stopped, Err(SimError::Replica { node, .. }) if node == id),
                "{stopped:?}"
            );
            run.cluster.give(id, next);
            run.cluster.restart(id).unwrap();
            run.write().await;
            run.done().await;
        })
    });
}
