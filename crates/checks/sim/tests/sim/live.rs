//! Answers that a node keeps up to date, under faults: writers change what
//! some questions read, on two shards and across them, while leaders are cut
//! off and shards split. Whatever a listener is told, all of its answers are
//! what the questions answer as of the moment it is told of, and soon after
//! the last write they are what the shards hold.
//!
//! `specs/live/live.qnt` is the model of it, and `specs/live/committee.qnt` of
//! the same on a Byzantine fault tolerant shard ([`lied`]).
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

mod lied;

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::{Either, join, select};
use oleaph_client::{Direct, Shards, Snapshot};
use oleaph_live::{Found, Keeper, Listening, News, Session, Source, Unfound};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults, Outcome, Rng, each_seed};
use oleaph_storage::{Deadline, WriteBatch};
use openraft_rt_sim::SimRuntime;

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 60;
const KEYS: [&str; 5] = ["a", "b", "c", "m", "n"];
/// The first key of the second shard.
const SPLIT_AT: &str = "k";
/// How long after the last write a listener is told of it at the latest.
const SOON: Duration = Duration::from_secs(40);

type Values = Vec<Option<Vec<u8>>>;

/// Reads two keys, and two more that depend on what the first holds.
struct Chosen {
    space: SpaceId,
    ran: Arc<AtomicU64>,
}

/// The keys that question `ask` reads, given what the first of them holds.
fn read(ask: usize, first: Option<&[u8]>) -> [&'static str; 2] {
    let key = |at: usize| KEYS.get(at % KEYS.len()).copied().unwrap();
    let next = first.and_then(|value| value.last().copied()).unwrap_or(0);
    [key(ask), key(usize::from(next))]
}

impl<S: Shards> Source<S> for Chosen {
    type Ask = usize;
    type Answer = Values;

    async fn answer(
        &self,
        ask: &usize,
        shards: &Listening<'_, S>,
    ) -> Result<Found<Values>, Unfound> {
        let _count = self.ran.fetch_add(1, Ordering::Relaxed);
        let direct = Direct::new(shards);
        let [first, _] = read(*ask, None);
        let get = async |key: &str| {
            let value = direct.get(self.space, key.as_bytes()).await;
            value.map_err(|_| Unfound::new())
        };
        let one = get(first).await?;
        let [_, second] = read(*ask, one.as_deref());
        let other = get(second).await?;
        Ok(Found::new(vec![one, other]))
    }
}

/// What the questions of `space` answer as of `moment`, read once and for all.
async fn truth(
    (shards, space): (&impl Shards, SpaceId),
    moment: Deadline,
) -> BTreeMap<usize, Values> {
    let snapshot = Snapshot::at(shards, space, moment);
    let held = loop {
        let keys = KEYS.map(|key| key.as_bytes().to_vec());
        match snapshot.values(keys).await {
            Ok(held) => break held,
            Err(_) => SimRuntime::sleep(Duration::from_millis(50)).await,
        }
    };
    let held: BTreeMap<_, _> = KEYS.into_iter().zip(held).collect();
    let value = |key: &str| held.get(key).cloned().flatten();
    let answers = (0..KEYS.len()).map(|ask| {
        let [first, _] = read(ask, None);
        let one = value(first);
        let [_, second] = read(ask, one.as_deref());
        (ask, vec![one, value(second)])
    });
    answers.collect()
}

/// Writes, and has leaders change: the moment after the last write.
async fn disturb(cluster: &Cluster, rng: &mut Rng) -> Deadline {
    let direct = Direct::new(cluster);
    for step in 0..STEPS {
        match rng.below(100) {
            0..75 => {
                let count = 1 + rng.below(2);
                let batch = (0..count).fold(WriteBatch::new(), |batch, _| {
                    let key = *rng.pick(&KEYS).unwrap();
                    let next = u8::try_from(rng.below(5)).unwrap();
                    let value = [&step.to_le_bytes()[..], &[next]].concat();
                    batch.put(key, value)
                });
                // One that is uncertain is as good.
                let _written = direct.write(SpaceId::DEFAULT, batch).await;
            }
            75..85 => cluster
                .leader()
                .into_iter()
                .for_each(|id| cluster.isolate(id)),
            85..87 => drop(cluster.split(b"c").await),
            _ => cluster.heal(),
        }
        let gap = if rng.below(4) == 0 { 4000 } else { 60 };
        SimRuntime::sleep(Duration::from_millis(rng.below(gap))).await;
    }
    cluster.heal();
    let all = KEYS
        .iter()
        .fold(WriteBatch::new(), |batch, key| batch.put(*key, "end"));
    while direct.write(SpaceId::DEFAULT, all.clone()).await.is_err() {
        SimRuntime::sleep(Duration::from_millis(100)).await;
    }
    Shards::now(cluster)
}

/// Follows every question of `keeper` until it was told of a moment after
/// `last`, and checks each answer it has: how many times it was told another.
async fn follow<S: Shards + Send>(
    seed: u64,
    (shards, space): (&impl Shards, SpaceId),
    keeper: &Arc<Keeper<S, Chosen>>,
    last: &AtomicU64,
) -> usize {
    let mut chance = Rng::new(seed.wrapping_add(1));
    let mut session = Session::new(Arc::clone(keeper));
    for ask in 0..KEYS.len() {
        session.follow(ask, ask);
    }
    let mut told = 0_usize;
    let mut before = Deadline::ZERO;
    loop {
        // Whoever waits may give up and wait again.
        let patience = Duration::from_millis(1 + chance.below(3000));
        let news = SimRuntime::timeout(patience, session.next()).await;
        let last = Deadline::from_nanos(last.load(Ordering::Relaxed));
        let Ok(News {
            moment, changed, ..
        }) = news
        else {
            let now = shards.now();
            assert!(
                last == Deadline::ZERO || now.since(last) < SOON,
                "seed {seed}: told of {before} at {now}, written until {last}"
            );
            continue;
        };
        assert!(moment >= before, "seed {seed}: time goes on");
        before = moment;
        told += changed.len();
        for (ask, answer) in &truth((shards, space), moment).await {
            let has = session.answer(ask);
            assert_eq!(has, Some(answer), "seed {seed}: {ask} at {moment}");
        }
        if last > Deadline::ZERO && moment >= last {
            return told;
        }
    }
}

/// How many times something was told, and how many times a question ran.
fn run(seed: u64) -> (usize, u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let split = cluster.split(SPLIT_AT.as_bytes()).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let cluster = Arc::new(cluster);
        let ran = Arc::new(AtomicU64::new(0));
        let source = Chosen {
            space: SpaceId::DEFAULT,
            ran: Arc::clone(&ran),
        };
        let keeper =
            Arc::new(Keeper::new(Arc::clone(&cluster), source, NonZeroUsize::MIN).unwrap());
        let last = AtomicU64::new(0);
        let told = {
            let listening = pin!(keeper.listen());
            let disturbing = async {
                let end = disturb(&cluster, &mut rng).await;
                last.store(end.nanos(), Ordering::Relaxed);
            };
            let both = pin!(join(
                follow(seed, (&cluster, SpaceId::DEFAULT), &keeper, &last),
                disturbing
            ));
            match select(both, listening).await {
                Either::Left(((told, ()), _)) => told,
                Either::Right(_) => panic!("seed {seed}: nobody listens"),
            }
        };
        (told, ran.load(Ordering::Relaxed))
    })
}

//= docs/live.md#what-it-promises
//# **No change is missed.**
//= docs/live.md#what-it-promises
//# All answers of a connection are of the same moment, as if they had been
//# read at once.
#[test]
fn a_listener_has_the_answers_as_of_the_moment_it_is_told_of() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, run).unwrap();
    assert!(runs.iter().all(|(told, _)| *told > 5), "{runs:?}");
}
