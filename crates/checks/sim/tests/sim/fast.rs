//! Writes on the fast path (CURP), under faults: clients set keys of a
//! space kept `fast`, each key by one client at a time with rising
//! values, while replicas crash, lose power, restart and get cut off.
//! Whatever happens, a write a client was told applied stays: a key never
//! ends older than the last value acknowledged, nor holds a value never
//! sent, and every replica ends with the same state.
//!
//! With a fixed delay on every link, a write on the fast path takes one
//! round trip between the client and the replicas, where a write kept
//! `sync` takes two: one to the leader and one from it to its voters.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use futures_util::future::join;
use oleaph_client::{Direct, Error};
use oleaph_meta::{Durability, SpaceName};
use oleaph_raft::rt::{AsyncRuntime as _, Instant as _};
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults, Rng, each_seed};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::{SimInstant, SimRuntime};

const DEFAULT_SEEDS: u64 = 8;

/// Seeds that once failed: 158 applied a write given up on after a later one.
const REGRESSIONS: [u64; 1] = [158];
const STEPS: u64 = 60;
const KEYS: u64 = 4;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

fn key(index: u64) -> Vec<u8> {
    format!("key/{index}").into_bytes()
}

fn value(bytes: &[u8]) -> u64 {
    std::str::from_utf8(bytes).unwrap().parse().unwrap()
}

/// What the writes of one key were told: the last value acknowledged and
/// the last value sent.
#[derive(Debug, Default, Clone, Copy)]
struct Told {
    acknowledged: u64,
    sent: u64,
    uncertain: u64,
}

/// A space called `quick`, kept `fast`, which the client knows of.
async fn quick(cluster: &mut Cluster) -> SpaceId {
    let name: SpaceName = "quick".parse().unwrap();
    let space = cluster.create_space(&name).await.expect("created").space();
    cluster.settle().await.unwrap();
    assert!(
        cluster.keep(&name, Durability::Fast).await.is_some(),
        "kept fast"
    );
    cluster.settle().await.unwrap();
    space
}

/// Sets key `index` to the next value.
async fn set(cluster: &Cluster, space: SpaceId, index: u64, told: Told) -> Told {
    let next = told.sent + 1;
    let batch = WriteBatch::new().put(key(index), next.to_string());
    let stored = Direct::new(cluster).store(space, batch).await;
    match stored {
        Ok(()) => Told {
            acknowledged: next,
            sent: next,
            ..told
        },
        Err(Error::Uncertain) => Told {
            sent: next,
            uncertain: told.uncertain + 1,
            ..told
        },
        Err(_) => Told { sent: next, ..told },
    }
}

/// Two writes at once, of two keys.
async fn writes(cluster: &Cluster, space: SpaceId, rng: &mut Rng, told: &mut [Told]) {
    let first = rng.below(KEYS);
    let second = (first + 1 + rng.below(KEYS - 1)) % KEYS;
    let (one, other) = join(
        set(cluster, space, first, told[usize::try_from(first).unwrap()]),
        set(
            cluster,
            space,
            second,
            told[usize::try_from(second).unwrap()],
        ),
    )
    .await;
    told[usize::try_from(first).unwrap()] = one;
    told[usize::try_from(second).unwrap()] = other;
}

fn crash_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.up()).copied() {
        cluster.crash(id).unwrap();
    }
}

fn lose_power_of_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.up()).copied() {
        cluster.lose_power(id).unwrap();
    }
}

fn restart_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.down()).copied() {
        cluster.restart(id).unwrap();
    }
}

fn run(seed: u64) -> Vec<Told> {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let size = if seed.is_multiple_of(2) { 3 } else { 5 };
        let mut cluster = Cluster::start(seed, size, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let space = quick(&mut cluster).await;
        let mut told = vec![Told::default(); usize::try_from(KEYS).unwrap()];
        for _ in 0..STEPS {
            match rng.below(100) {
                0..70 => writes(&cluster, space, &mut rng, &mut told).await,
                70..75 => crash_one(&mut cluster, &mut rng),
                75..78 => lose_power_of_one(&mut cluster, &mut rng),
                78..90 => restart_one(&mut cluster, &mut rng),
                90..95 => cluster
                    .leader()
                    .into_iter()
                    .for_each(|id| cluster.isolate(id)),
                _ => cluster.heal(),
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let states = cluster.states().unwrap();
        let first = states.values().next().expect("a replica");
        for (id, state) in &states {
            assert_eq!(state, first, "seed {seed}: {id} agrees");
        }
        for (index, heard) in (0..KEYS).zip(&told) {
            let held = first
                .get_in(space, &key(index))
                .map_or(0, |bytes| value(&bytes));
            assert!(
                (heard.acknowledged..=heard.sent).contains(&held),
                "seed {seed}: key {index} holds {held}, told {heard:?}"
            );
        }
        cluster.shutdown().unwrap();
        told
    })
}

//= docs/cluster.md#durability
//# as safe as `sync`
#[test]
fn a_write_on_the_fast_path_that_was_done_stays() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &REGRESSIONS).unwrap();
    let runs = each_seed(&seeds, run).expect("every seed's run");
    let acknowledged: u64 = runs.iter().flatten().map(|told| told.acknowledged).sum();
    assert!(acknowledged > 0, "writes apply: {runs:?}");
}

/// One-way delay of every link in [`a_write_on_the_fast_path_takes_one_round_trip`].
const ONE_WAY: Duration = Duration::from_millis(50);
/// Writes timed in each space.
const TIMED: u64 = 20;

/// How long `TIMED` writes, one after the other, take on average in
/// `space`.
async fn timed(cluster: &Cluster, space: SpaceId) -> Duration {
    let start = SimInstant::now();
    for index in 0..TIMED {
        let batch = WriteBatch::new().put(key(index % KEYS), index.to_string());
        Direct::new(cluster)
            .store(space, batch)
            .await
            .expect("stored");
    }
    (SimInstant::now() - start) / u32::try_from(TIMED).unwrap()
}

//= docs/architecture.md#consensus
//# a superquorum of the voters records a write as the leader appends it, and
//# the client has its answer after one round trip
//= docs/cluster.md#durability
//# a write that only sets or removes keys, which no other touched for a while,
//# takes one round trip
#[test]
#[expect(
    clippy::print_stderr,
    reason = "it reports what a write took, as a bench does"
)]
fn a_write_on_the_fast_path_takes_one_round_trip() {
    SimRuntime::with_seed(61).block_on(async {
        let mut faults = Faults::default();
        faults.min_delay = ONE_WAY;
        faults.max_delay = ONE_WAY;
        faults.loss_per_mille = 0;
        faults.duplicate_per_mille = 0;
        faults.client_delay = ONE_WAY;
        let mut cluster = Cluster::start(61, 5, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let space = quick(&mut cluster).await;
        cluster.set_faults(faults);
        // A leader that heard from every voter over the slower links.
        SimRuntime::sleep(Duration::from_secs(1)).await;
        let slow = timed(&cluster, SpaceId::DEFAULT).await;
        let fast = timed(&cluster, space).await;
        eprintln!("one-way {ONE_WAY:?}: sync {slow:?} a write, fast {fast:?}");
        let round_trip = ONE_WAY * 2;
        assert!(
            fast < round_trip + ONE_WAY,
            "fast takes one round trip: {fast:?}"
        );
        assert!(
            slow >= round_trip * 2,
            "sync takes two round trips: {slow:?}"
        );
        cluster.shutdown().unwrap();
    });
}
