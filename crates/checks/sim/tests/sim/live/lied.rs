//! The same on a Byzantine fault tolerant shard, while one member of its
//! committee lies and others are cut off now and then. Neither a value that no
//! one wrote nor a change kept quiet shows in an answer, and a member that
//! calls everything changed costs few more runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::{Either, join, select};
use oleaph_client::{Direct, Shards};
use oleaph_live::Keeper;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::{Cluster, Committee, Faults, Lie, Rng, each_seed};
use oleaph_storage::{Deadline, WriteBatch};
use openraft_rt_sim::SimRuntime;

use super::{Chosen, KEYS, follow};

const DEFAULT_SEEDS: u64 = 10;
const STEPS: u64 = 40;
/// The lies, one per seed in turn. The first members are asked first.
const LIES: [Lie; 5] = [
    Lie::Hush,
    Lie::Alarm,
    Lie::Values,
    Lie::Silence,
    Lie::Results,
];

/// Writes, and has members be cut off: the moment after the last write.
async fn disturb(shards: &impl Shards, committee: &Committee, rng: &mut Rng) -> Deadline {
    let direct = Direct::new(shards);
    let space = committee.space();
    for step in 0..STEPS {
        match rng.below(100) {
            0..80 => {
                let key = *rng.pick(&KEYS).unwrap();
                let next = u8::try_from(rng.below(5)).unwrap();
                let value = [&step.to_le_bytes()[..], &[next]].concat();
                // One that is uncertain is as good.
                let _written = direct.write(space, WriteBatch::new().put(key, value)).await;
            }
            80..88 => committee.isolate(*rng.pick(&committee.members()).unwrap()),
            _ => committee.heal(),
        }
        let gap = if rng.below(4) == 0 { 4000 } else { 200 };
        SimRuntime::sleep(Duration::from_millis(rng.below(gap))).await;
    }
    committee.heal();
    let all = KEYS
        .iter()
        .fold(WriteBatch::new(), |batch, key| batch.put(*key, "end"));
    while direct.write(space, all.clone()).await.is_err() {
        SimRuntime::sleep(Duration::from_millis(100)).await;
    }
    shards.now()
}

/// How the committee lied, how many times something was told, and how many
/// times a question ran.
fn run(seed: u64) -> (Lie, usize, u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 4, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let nth = usize::try_from(seed).unwrap();
        let ids = cluster.ids();
        let liars = ids.iter().flat_map(|id| LIES.map(|lie| (*id, lie)));
        let liar = liars.cycle().nth(nth).unwrap();
        let committee = Committee::charter(&cluster, seed, Some(liar)).await;
        let committee = committee.unwrap();
        // The committee keeps what a client learns.
        cluster.shutdown().unwrap();
        let client = committee.client(seed);
        let node = committee.client(seed + 1000);
        assert!(node.learn().await, "seed {seed}: the node learns");
        assert!(client.learn().await, "seed {seed}: the client learns");
        let ran = Arc::new(AtomicU64::new(0));
        let source = Chosen {
            space: committee.space(),
            ran: Arc::clone(&ran),
        };
        let keeper = Arc::new(Keeper::new(node, source).unwrap());
        let last = AtomicU64::new(0);
        let listening = std::pin::pin!(keeper.listen());
        let disturbing = async {
            let end = disturb(&client, &committee, &mut rng).await;
            last.store(end.nanos(), Ordering::Relaxed);
        };
        let following = follow(seed, (&client, committee.space()), &keeper, &last);
        let both = Box::pin(join(following, disturbing));
        let told = match select(both, listening).await {
            Either::Left(((told, ()), _)) => told,
            Either::Right(_) => panic!("seed {seed}: nobody listens"),
        };
        (liar.1, told, ran.load(Ordering::Relaxed))
    })
}

//= docs/live.md#on-bft-spaces
//# **a member
//# that lies cannot keep a change from you**, nor show you a value that nobody wrote
#[test]
fn no_member_that_lies_shows_in_an_answer() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, run).unwrap();
    assert!(runs.iter().all(|(_, told, _)| *told > 5), "{runs:?}");
    println!("{runs:?}");
}
