//! Transactions under faults: concurrent transfers between accounts while
//! replicas crash, restart and get cut off, and decisions are forgotten,
//! on one shard and across two.
//! Whatever happens, no transfer is applied by half or twice, so the
//! accounts always hold the money they started with, and every replica
//! ends with the same state. A procedure whose keys lie on two shards runs
//! ahead in a transaction across them, which reads each key and span from
//! its shard as the run reaches it and commits its writes on both at once.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::ops::Bound;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join;
use oleaph_client::{Across, Collected, Collector, Coordinator, Error, Transacted};
use oleaph_consensus::Transaction as _;
use oleaph_raft::Flush;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults, Holdings, Outcome, Rng, SimTxn, each_seed};
use oleaph_storage::{
    Abort, Allowance, Body, Call, Calling, Digest, Interpret, Interpreted, Kept, Language, Library,
    WriteBatch, interpret_with,
};
use openraft_rt_sim::SimRuntime;

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 60;
const ACCOUNTS: u64 = 4;
const OPENING: u64 = 100;
/// The account the second shard starts at, when the accounts are split.
const SPLIT_AT: u64 = 2;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

fn seeds() -> Vec<u64> {
    oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap()
}

fn account(index: u64) -> Vec<u8> {
    format!("account/{index}").into_bytes()
}

fn amount(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().expect("an amount"))
}

fn balance(txn: &mut SimTxn<'_>, index: u64) -> oleaph_consensus::Result<u64> {
    Ok(txn.get(&account(index))?.map_or(0, |bytes| amount(&bytes)))
}

async fn balance_across(txn: &mut Across<'_, Cluster>, index: u64) -> Result<u64, Error> {
    Ok(txn
        .get(&account(index))
        .await?
        .map_or(0, |bytes| amount(&bytes)))
}

/// Moves `sum` from one account to another in `txn`, as [`transfer`] does.
async fn transfer_across(
    txn: &mut Across<'_, Cluster>,
    from: u64,
    to: u64,
    sum: u64,
) -> Result<(), Error> {
    let source = balance_across(txn, from).await?;
    let target = balance_across(txn, to).await?;
    let Some(left) = left(from, to, source, sum) else {
        return Ok(());
    };
    txn.put(&account(from), left.to_le_bytes()).await?;
    txn.put(&account(to), target.checked_add(sum).unwrap().to_le_bytes())
        .await
}

/// The money in every account a replica holds.
fn total(holdings: &Holdings) -> u64 {
    (0..ACCOUNTS)
        .filter_map(|index| holdings.get(&account(index)).map(|value| amount(&value)))
        .sum()
}

/// What is left of `source` after `sum` moves out of it, if it holds that
/// much and the money moves between two accounts.
fn left(from: u64, to: u64, source: u64, sum: u64) -> Option<u64> {
    source.checked_sub(sum).filter(|_| from != to)
}

/// How a run's transactions reach the accounts.
#[derive(Debug, Clone, Copy)]
enum Client {
    /// Every account is on the first shard, and a transaction commits on
    /// it alone.
    OneShard,
    /// The accounts are split over two shards, and a transaction commits
    /// in two phases across them.
    Across,
}

/// Moves `sum` from one account to another, if the first holds that much
/// and the two differ.
async fn transfer(cluster: &Cluster, client: Client, from: u64, to: u64, sum: u64) -> Transacted {
    match client {
        Client::OneShard => {
            cluster
                .transact(|txn| {
                    let (source, target) = (balance(txn, from)?, balance(txn, to)?);
                    let Some(left) = left(from, to, source, sum) else {
                        return Ok(());
                    };
                    txn.put(account(from), left.to_le_bytes());
                    txn.put(account(to), target.checked_add(sum).unwrap().to_le_bytes());
                    Ok(())
                })
                .await
        }
        Client::Across => {
            let mut txn = Coordinator::new(cluster).begin(SpaceId::DEFAULT);
            match transfer_across(&mut txn, from, to, sum).await {
                Ok(()) => txn.commit().await,
                Err(_) => Transacted::Rejected,
            }
        }
    }
}

/// How the transactions of a run ended.
#[derive(Debug, Default)]
struct Tally {
    committed: u64,
    aborted: u64,
    other: u64,
}

impl Tally {
    const fn count(&mut self, outcome: Transacted) {
        let counter = match outcome {
            Transacted::Committed(_) => &mut self.committed,
            Transacted::Aborted => &mut self.aborted,
            Transacted::Rejected | Transacted::Unknown | _ => &mut self.other,
        };
        *counter = counter.saturating_add(1);
    }
}

/// Two transfers at once, often touching the same account, so that one of
/// them conflicts.
async fn transfers(cluster: &Cluster, client: Client, rng: &mut Rng, tally: &mut Tally) {
    let mut pick = || (rng.below(ACCOUNTS), rng.below(ACCOUNTS), rng.below(60));
    let (first, second) = (pick(), pick());
    let (first, second) = join(
        transfer(cluster, client, first.0, first.1, first.2),
        transfer(cluster, client, second.0, second.1, second.2),
    )
    .await;
    tally.count(first);
    tally.count(second);
}

fn crash_one(cluster: &mut Cluster, rng: &mut Rng) {
    let Some(id) = rng.pick(&cluster.up()).copied() else {
        return;
    };
    cluster.crash(id).unwrap();
}

fn restart_one(cluster: &mut Cluster, rng: &mut Rng) {
    let Some(id) = rng.pick(&cluster.down()).copied() else {
        return;
    };
    cluster.restart(id).unwrap();
}

fn run(client: Client, seed: u64) -> Tally {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let opening = (0..ACCOUNTS).fold(WriteBatch::new(), |batch, index| {
            batch.put(account(index), OPENING.to_le_bytes())
        });
        let outcome = cluster.write(opening).await;
        assert!(outcome == Outcome::Acked, "opened: {outcome:?}");
        if matches!(client, Client::Across) {
            let split = cluster.split(&account(SPLIT_AT)).await;
            assert_eq!(split, Outcome::Acked, "split");
            cluster.settle().await.unwrap();
        }
        let mut tally = Tally::default();
        for _ in 0..STEPS {
            match rng.below(100) {
                0..65 => transfers(&cluster, client, &mut rng, &mut tally).await,
                65..75 => crash_one(&mut cluster, &mut rng),
                75..88 => restart_one(&mut cluster, &mut rng),
                88..94 => cluster
                    .leader()
                    .into_iter()
                    .for_each(|id| cluster.isolate(id)),
                94..97 => {
                    let (_collected, ()) = join(
                        Collector::new(&cluster).collect(Duration::ZERO),
                        transfers(&cluster, client, &mut rng, &mut tally),
                    )
                    .await;
                }
                _ => cluster.heal(),
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        // Past the deadline of every transaction, so none is still kept.
        SimRuntime::sleep(Duration::from_secs(6)).await;
        let collected = Collector::new(&cluster).collect(Duration::ZERO).await;
        assert_eq!(collected, Collected::Forgotten, "seed {seed}: collected");
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let states = cluster.states().unwrap();
        let kept = states
            .values()
            .flat_map(Holdings::shards)
            .map(|state| state.kv().decisions().count())
            .sum::<usize>();
        assert_eq!(kept, 0, "seed {seed}: every decision forgotten");
        let first = states.values().next().expect("a replica");
        for (id, state) in &states {
            assert_eq!(state, first, "seed {seed}: {id} agrees");
        }
        assert_eq!(
            total(first),
            ACCOUNTS * OPENING,
            "seed {seed}: no money made or lost"
        );
        cluster.shutdown().unwrap();
        tally
    })
}

fn check(client: Client) {
    let tallies: Vec<Tally> =
        each_seed(&seeds(), |seed| run(client, seed)).expect("every seed's run");
    let committed: u64 = tallies.iter().map(|tally| tally.committed).sum();
    let aborted: u64 = tallies.iter().map(|tally| tally.aborted).sum();
    assert!(committed > 0, "transfers commit: {tallies:?}");
    assert!(aborted > 0, "concurrent transfers conflict: {tallies:?}");
}

#[test]
fn concurrent_transfers_neither_make_nor_lose_money() {
    check(Client::OneShard);
}

#[test]
fn concurrent_transfers_across_shards_neither_make_nor_lose_money() {
    check(Client::Across);
}

/// How often the disks are synced where a power loss may take writes: less
/// often than the deadlines of transactions pass ([`AGED`]), so that a
/// decision may be collected before any disk holds it.
const PERIOD: Duration = Duration::from_secs(60);
/// How many times the power goes in a run.
const POWER_LOSSES: u64 = 4;
/// Longer than any transaction has until its deadline.
const AGED: Duration = Duration::from_secs(6);

/// Moves money between two shards, forgetting the decisions past their
/// deadline meanwhile, until the power of every node goes at some moment.
async fn move_until_the_power_goes(cluster: &mut Cluster, rng: &mut Rng, tally: &mut Tally) {
    // Right after the collection, or at any moment of a run without one.
    let (aged, within) = if rng.below(2) == 0 {
        (Some(AGED), 50)
    } else {
        (None, 1_000)
    };
    let moment = Duration::from_millis(rng.below(within));
    let moving = async {
        if let Some(aged) = aged {
            transfers(cluster, Client::Across, rng, tally).await;
            SimRuntime::sleep(aged).await;
            let _collected = Collector::new(cluster).collect(Duration::ZERO).await;
        }
        loop {
            transfers(cluster, Client::Across, rng, tally).await;
        }
    };
    let moment = aged.unwrap_or_default().saturating_add(moment);
    let _cut: Result<(), _> = SimRuntime::timeout(moment, moving).await;
    for id in cluster.ids() {
        cluster.lose_power(id).unwrap();
    }
}

/// Moves money between two shards that sync their disks only every so often,
/// while the power of every node goes again and again. Returns how many
/// transfers committed.
fn run_through_power_losses(seed: u64) -> u64 {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let opening = (0..ACCOUNTS).fold(WriteBatch::new(), |batch, index| {
            batch.put(account(index), OPENING.to_le_bytes())
        });
        assert_eq!(cluster.write(opening).await, Outcome::Acked, "opened");
        let split = cluster.split(&account(SPLIT_AT)).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let mut tally = Tally::default();
        for loss in 0..POWER_LOSSES {
            cluster.set_flush(if loss.is_multiple_of(2) {
                Flush::Every(PERIOD)
            } else {
                Flush::Leader(PERIOD)
            });
            move_until_the_power_goes(&mut cluster, &mut rng, &mut tally).await;
            if cluster.settle().await.is_err() {
                cluster.forfeit().await.unwrap();
            }
            cluster
                .settle()
                .await
                .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
            // Whatever a shard still holds prepared is decided now.
            SimRuntime::sleep(AGED).await;
            let collected = Collector::new(&cluster).collect(Duration::ZERO).await;
            assert_eq!(collected, Collected::Forgotten, "seed {seed}: collected");
            cluster
                .settle()
                .await
                .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
            for (id, state) in &cluster.states().unwrap() {
                assert_eq!(
                    total(state),
                    ACCOUNTS * OPENING,
                    "seed {seed}: {id} holds no transfer by half"
                );
            }
        }
        cluster.shutdown().unwrap();
        tally.committed
    })
}

//= docs/cluster.md#durability
//# a power loss never leaves it applied in only some of them
#[test]
fn a_power_loss_of_every_node_leaves_no_transfer_across_shards_by_half() {
    let committed = each_seed(&seeds(), run_through_power_losses).expect("every seed's run");
    assert!(committed.iter().sum::<u64>() > 0, "transfers commit");
}

/// Adds up the counts of every key under `count/`, which lie on two
/// shards, and writes the sum to `sum` and a copy of it beside the
/// first count: it replies the sum.
struct Adding;

impl Interpret for Adding {
    fn interpret(
        &self,
        _body: Body<'_>,
        _call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let Ok(keys) = session.keys(
            Bound::Included(b"count/"),
            Bound::Excluded(b"count0"),
            0,
            u64::MAX,
        ) else {
            return Interpreted::Failed(b"unread".to_vec());
        };
        let mut sum = 0_u64;
        for key in keys {
            let Ok(Some(value)) = session.value(&key) else {
                return Interpreted::Failed(b"unread".to_vec());
            };
            sum = sum.saturating_add(String::from_utf8_lossy(&value).parse().unwrap_or(0));
        }
        let Ok(before) = session.value(b"count/sum") else {
            return Interpreted::Failed(b"unread".to_vec());
        };
        let sum = sum.to_string();
        session.write(
            WriteBatch::new()
                .put(b"count/a/copy".to_vec(), sum.clone())
                .put(b"count/sum".to_vec(), sum.clone()),
        );
        Interpreted::Replied([sum.as_bytes(), b" after ", &before.unwrap_or_default()].concat())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// The call of the adding procedure, which carries its body.
fn adding() -> Call {
    let _given = interpret_with(Language::Wasm, Arc::new(Adding));
    let body = b"adding".to_vec();
    Call::procedure(
        Digest::component(&body),
        b"add".to_vec(),
        vec![b"count/".to_vec()],
        Vec::new(),
    )
    .with_body(body)
}

#[test]
fn a_call_across_two_shards_reads_each_and_writes_both_at_once() {
    SimRuntime::with_seed(1).block_on(async {
        let mut cluster = Cluster::start(1, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let counts = WriteBatch::new()
            .put(b"count/a".to_vec(), b"2".to_vec())
            .put(b"count/b".to_vec(), b"3".to_vec())
            .put(b"count/x".to_vec(), b"5".to_vec());
        assert_eq!(cluster.write(counts).await, Outcome::Acked);
        assert_eq!(cluster.split(b"count/m").await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let kept = Kept::new(None, Allowance::DEFAULT);

        let mut txn = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        let reply = txn
            .run_in(SpaceId::DEFAULT, &adding(), &kept)
            .await
            .unwrap();
        assert_eq!(reply, Ok(Interpreted::Replied(b"10 after ".to_vec())));
        assert!(matches!(txn.commit().await, Transacted::Committed(_)));

        let mut read = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        assert_eq!(read.get(b"count/sum").await.unwrap(), Some(b"10".to_vec()));
        assert_eq!(
            read.get(b"count/a/copy").await.unwrap(),
            Some(b"10".to_vec())
        );

        // Run again, it reads its own sums too.
        let mut again = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        let added = again
            .run_in(SpaceId::DEFAULT, &adding(), &kept)
            .await
            .unwrap();
        assert_eq!(added, Ok(Interpreted::Replied(b"30 after 10".to_vec())));
        assert!(matches!(again.commit().await, Transacted::Committed(_)));
        assert!(cluster.shards().len() >= 2, "{:?}", cluster.shards());

        // A count written between the run and its commit aborts it.
        let mut raced = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        let raced_reply = raced
            .run_in(SpaceId::DEFAULT, &adding(), &kept)
            .await
            .unwrap();
        assert!(raced_reply.is_ok(), "{raced_reply:?}");
        let late = WriteBatch::new().put(b"count/x".to_vec(), b"6".to_vec());
        assert_eq!(cluster.write(late).await, Outcome::Acked);
        assert!(matches!(raced.commit().await, Transacted::Aborted));
        let mut after = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        assert_eq!(after.get(b"count/sum").await.unwrap(), Some(b"30".to_vec()));
    });
}

#[test]
fn a_call_that_touches_a_key_it_does_not_declare_writes_nothing() {
    SimRuntime::with_seed(2).block_on(async {
        let mut cluster = Cluster::start(2, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let narrow = Call::procedure(
            Digest::component(b"adding"),
            b"add".to_vec(),
            vec![b"count/a".to_vec()],
            Vec::new(),
        )
        .with_body(b"adding".to_vec());
        let _given = interpret_with(Language::Wasm, Arc::new(Adding));
        let mut txn = Coordinator::new(&cluster).begin(SpaceId::DEFAULT);
        let kept = Kept::new(None, Allowance::DEFAULT);
        let reply = txn.run_in(SpaceId::DEFAULT, &narrow, &kept).await.unwrap();
        assert!(matches!(reply, Err(Abort::Undeclared(_))), "{reply:?}");
    });
}
