//! Plain reads beside transactions across shards that stop right after
//! they committed, under faults: a write appends one element to a list on
//! each shard, and its coordinator tells the shard that is not the primary
//! nothing. A read finds every element that anybody was shown before it
//! started, on whichever shard, though that shard was not told.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test code: counts that stay small"
)]

use std::time::Duration;

use futures_util::future::{join, join_all};
use oleaph_client::{Call, Direct, Reply, Shards as _};
use oleaph_history::Element;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_sim::{Cluster, Faults, Rng, each_seed};
use openraft_rt_sim::SimRuntime;

use super::{SPLIT_AT, Step, crash_one, decode, key, restart_one, split, stranded};

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 40;
/// How many readers read at once, each this many times.
const READERS: u64 = 2;
const READS: u64 = 3;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

/// The list each write appends to on the primary, and the other.
pub(super) const LISTS: [u64; 2] = [0, SPLIT_AT];

/// Reads the lists by turns, each read after the last: how many came out.
/// The lists get the same elements in the same order, so a read that finds
/// fewer than the one before missed a write.
async fn read_on(cluster: &Cluster, seed: u64) -> u64 {
    let mut shown = Vec::new();
    let mut came = 0;
    for index in (0..READS).flat_map(|_| LISTS) {
        let list = key(index);
        let read = Direct::new(cluster).get(SpaceId::DEFAULT, &list);
        // A shard without a leader answers nobody.
        let Ok(value) = read.await else {
            continue;
        };
        let found = decode(value.as_deref());
        assert!(
            found.starts_with(&shown),
            "seed {seed}: list {index} holds {found:?} after {shown:?} was read"
        );
        shown = found;
        came += 1;
    }
    came
}

/// Whether `second` holds the value of its list beside a transaction
/// prepared there.
pub(super) async fn is_beside(cluster: &Cluster, second: ShardId) -> bool {
    let read = Call::Latest(vec![key(SPLIT_AT)], oleaph_storage::Quota::MOST);
    let reply = cluster.call(second, read).await;
    matches!(reply, Some(Reply::Beside(..)))
}

/// How many reads came out, and how often one was about to meet a
/// transaction.
fn run(seed: u64) -> (u64, u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let [_, second] = split(&mut cluster).await;
        let (mut came, mut met) = (0, 0);
        for step in 0..STEPS {
            match rng.below(100) {
                0..6 => crash_one(&mut cluster, &mut rng),
                6..18 => restart_one(&mut cluster, &mut rng),
                18..21 => cluster
                    .leader()
                    .into_iter()
                    .for_each(|id| cluster.isolate(id)),
                21..30 => cluster.heal(),
                _ => {
                    let steps = LISTS.map(|index| Step::Append(index, Element::new(step)));
                    let writing = stranded(&cluster, &steps);
                    let reading = join_all((0..READERS).map(|_| read_on(&cluster, seed)));
                    let (_ended, read) = join(writing, reading).await;
                    came += read.into_iter().sum::<u64>();
                    met += u64::from(is_beside(&cluster, second).await);
                    came += read_on(&cluster, seed).await;
                }
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        came += read_on(&cluster, seed).await;
        cluster.shutdown().unwrap();
        (came, met)
    })
}

#[test]
fn a_plain_read_misses_no_write_shown_before_it() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, run).expect("every seed's run");
    let count = u64::try_from(runs.len()).unwrap();
    let came: u64 = runs.iter().map(|(came, _)| came).sum();
    let met: u64 = runs.iter().map(|(_, met)| met).sum();
    assert!(came > 10 * count, "reads come out: {came}");
    assert!(met > count, "beside a transaction: {met} in {count} runs");
}
