//! Clusters under random faults, membership changes, splits and replica
//! moves: whatever happens, an acknowledged write is never lost, every
//! replica of a shard ends with the same state, the shards hold every key
//! once, and the same seed replays the same run. Meanwhile spans of keys
//! move between memory and pages.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::{Duty, Route};
use oleaph_raft::rt::{AsyncRuntime as _, Instant as _};
use oleaph_raft::{Flush, NodeId};
use oleaph_shard::{Shard, ShardId, ShardMap, ShardState, SpaceId};
use oleaph_sim::{Cluster, Faults, Holdings, Outcome, Rng, SimError, each_seed};
use oleaph_storage::{End, Restrata, Room, Span, Spans, WriteBatch};
use openraft_rt_sim::{SimInstant, SimRuntime};

const DEFAULT_SEEDS: u64 = 12;
const STEPS: u64 = 120;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

/// What one simulated run did and how it ended.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    /// Every step and its outcome, for comparing runs.
    trace: Vec<String>,
    /// Keys whose writes were acknowledged.
    acked: BTreeSet<Vec<u8>>,
    /// When each acknowledged write was acknowledged, in simulated time.
    acked_at: BTreeMap<Vec<u8>, Duration>,
    /// When a node lost power, in simulated time.
    power_losses: Vec<Duration>,
    /// Keys whose writes may or may not have happened.
    unknown: BTreeSet<Vec<u8>>,
    /// What every node held after the cluster settled.
    states: BTreeMap<NodeId, Holdings>,
    /// The id the next node to join gets. Ids are never reused: a node
    /// that left keeps its directory.
    next_id: u64,
}

/// The fewest and the most nodes the schedule keeps in the cluster.
const MIN_NODES: usize = 3;
const MAX_NODES: usize = 5;

fn seeds() -> Vec<u64> {
    oleaph_sim::seeds(DEFAULT_SEEDS, &REGRESSIONS).unwrap()
}

/// Seeds that once failed, run every time:
/// - 16: a leave ran before the client learned of a split, and missed the
///   new shard.
/// - 205: a split whose outcome was unknown applied after settle first
///   looked.
/// - 62: a split asked for twice, and refused the second time, took the files
///   of the half the first one made.
/// - 484: a replica that opened on the half of a split led without knowing
///   what was committed, and sent no snapshot to those that lacked one.
/// - 232: a node left right after a split, before the registry held the new
///   shard, which counted on it for good.
const REGRESSIONS: [u64; 5] = [16, 62, 205, 232, 484];

/// Simulated time since the start.
fn elapsed() -> Duration {
    SimInstant::now().elapsed_since_start()
}

/// Runs a random schedule of writes, crashes, restarts, partitions, joins,
/// leaves, splits, moves and pauses for `seed`, then settles the cluster.
/// Every replica but the meta shard's syncs its log as `flush` says.
fn run(seed: u64, flush: Flush) -> Run {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        let mut run = Run {
            trace: Vec::new(),
            acked: BTreeSet::new(),
            acked_at: BTreeMap::new(),
            power_losses: Vec::new(),
            unknown: BTreeSet::new(),
            states: BTreeMap::new(),
            next_id: 4,
        };
        for step in 0..STEPS {
            // Replicas that opened since the last step start syncing each
            // append.
            cluster.set_flush(flush);
            let _placed = cluster.restrata(&paged(step), room(step)).unwrap();
            let event = act(&mut cluster, &mut rng, step, &mut run).await.unwrap();
            // A machine that left goes once no power loss takes that back.
            if event.starts_with("leave") && event.ends_with("Acked") {
                SimRuntime::sleep(kept_after(flush)).await;
            }
            run.trace.push(format!("{step}: {event}"));
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        let mut settled = cluster.settle().await;
        if settled.is_err() && flush != Flush::EachAppend {
            // Most replicas of a shard may have lost what no disk held.
            cluster.forfeit().await.unwrap();
            settled = cluster.settle().await;
        }
        settled.unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        // A few calls take every replica where its keys go: some first wait
        // for an image of what changed, which pages keep.
        let last = STEPS.saturating_sub(1);
        let mut placed = BTreeMap::new();
        for _ in 0..PLACINGS {
            placed = cluster.restrata(&paged(last), room(last)).unwrap();
            SimRuntime::sleep(Duration::from_millis(MAX_GAP_MS)).await;
        }
        assert!(
            !placed.is_empty() && placed.values().all(|place| *place == Restrata::Settled),
            "seed {seed}: every replica keeps its keys where they go: {placed:?}"
        );
        assert!(
            placed.keys().all(|(_, shard)| *shard != ShardId::META),
            "seed {seed}: the meta shard keeps its keys in memory: {placed:?}"
        );
        run.states = cluster.states().unwrap();
        run.trace.push(format!("settled: {:?}", cluster.statuses()));
        cluster.shutdown().unwrap();
        run
    })
}

/// How long a node that left still runs where logs sync as `flush` says.
const fn kept_after(flush: Flush) -> Duration {
    if let Flush::Every(period) | Flush::Leader(period) = flush {
        period.saturating_mul(2)
    } else {
        Duration::ZERO
    }
}

/// The spans whose keys every replica keeps in pages at `step`: none,
/// some, then others in turn, so that keys move into pages and back while
/// faults go on. Whatever they are, every replica ends with the same
/// state.
fn paged(step: u64) -> Spans {
    let span = |start: &str, end: Option<&str>| {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.as_bytes().to_vec()));
        Span::new(start, end).unwrap()
    };
    match step.div_euclid(20) % 3 {
        0 => Spans::default(),
        1 => Spans::from(&span("key-2", Some("key-6"))),
        _ => Spans::from(&span("key-4", None)),
    }
}

/// How much memory each replica has for its keys at `step`: all it wants, too
/// little for all of them, or none, each for some steps, at others than those
/// where [`paged`] changes.
const fn room(step: u64) -> Room {
    match step.div_euclid(15) % 4 {
        0 => Room::All,
        1 | 3 => Room::Bytes(500),
        _ => Room::Bytes(0),
    }
}

/// How often the replicas are told where their keys go once the cluster
/// settled.
const PLACINGS: usize = 20;

/// How a node stops.
#[derive(Debug, Clone, Copy)]
enum Stop {
    /// Its process stops: what reached the file system survives.
    Crash,
    /// Its power goes: what was not durable is lost.
    PowerOff,
}

/// Stops a node that is up, drawn by `rng`, as `how` says.
#[expect(clippy::panic_in_result_fn, reason = "the step checks what it did")]
fn stop(
    cluster: &mut Cluster,
    rng: &mut Rng,
    how: Stop,
    run: &mut Run,
) -> Result<String, SimError> {
    let name = match how {
        Stop::Crash => "crash",
        Stop::PowerOff => "power-off",
    };
    let Some(id) = rng.pick(&cluster.up()).copied() else {
        return Ok(format!("{name}: none up"));
    };
    match how {
        Stop::Crash => cluster.crash(id)?,
        Stop::PowerOff => {
            cluster.lose_power(id)?;
            run.power_losses.push(elapsed());
        }
    }
    assert!(cluster.down().contains(&id), "{id} is down");
    Ok(format!("{name} {id}"))
}

/// Takes one random step.
async fn act(
    cluster: &mut Cluster,
    rng: &mut Rng,
    step: u64,
    run: &mut Run,
) -> Result<String, SimError> {
    let roll = rng.below(100);
    let event = match roll {
        0..52 => {
            let key = format!("key-{step}").into_bytes();
            let outcome = cluster
                .write(WriteBatch::new().put(key.clone(), b"value".to_vec()))
                .await;
            match outcome {
                Outcome::Acked => {
                    let _first: Option<Duration> = run.acked_at.insert(key.clone(), elapsed());
                    let _new: bool = run.acked.insert(key);
                }
                Outcome::Unknown => drop(run.unknown.insert(key)),
                Outcome::Rejected => {}
                _ => panic!("an outcome added to oleaph-sim: {outcome:?}"),
            }
            format!("write -> {outcome:?}")
        }
        52..56 => {
            let at = format!("key-{}", rng.below(STEPS)).into_bytes();
            let outcome = cluster.split(&at).await;
            format!("split {} -> {outcome:?}", String::from_utf8_lossy(&at))
        }
        56..62 => stop(cluster, rng, Stop::Crash, run)?,
        62..66 => stop(cluster, rng, Stop::PowerOff, run)?,
        66..78 => match rng.pick(&cluster.down()).copied() {
            Some(id) => {
                cluster.restart(id)?;
                format!("restart {id}")
            }
            None => "restart: none down".to_owned(),
        },
        78..84 => rng.pick(&cluster.ids()).copied().map_or_else(
            || "isolate: no replicas".to_owned(),
            |id| {
                cluster.isolate(id);
                format!("isolate {id}")
            },
        ),
        84..90 => {
            cluster.heal();
            "heal".to_owned()
        }
        90..92 => {
            // Every node loses power at once: an acknowledged write that
            // a quorum had not made durable is lost now.
            for id in cluster.up() {
                cluster.lose_power(id)?;
            }
            run.power_losses.push(elapsed());
            for id in cluster.ids() {
                cluster.restart(id)?;
            }
            "restart all".to_owned()
        }
        92..95 if cluster.ids().len() < MAX_NODES => {
            let id = NodeId::new(run.next_id);
            run.next_id = run.next_id.saturating_add(1);
            let outcome = cluster.join(id).await?;
            format!("join {id} -> {outcome:?}")
        }
        95..97 if cluster.ids().len() > MIN_NODES => match rng.pick(&cluster.ids()).copied() {
            Some(id) => {
                let outcome = cluster.leave(id).await?;
                format!("leave {id} -> {outcome:?}")
            }
            None => "leave: no replicas".to_owned(),
        },
        97..99 => {
            let shard = rng.pick(&cluster.shards()).map(Shard::id);
            let voters = shard.and_then(|shard| cluster.voters_of(shard));
            let others: Vec<NodeId> = cluster
                .ids()
                .into_iter()
                .filter(|id| voters.as_ref().is_some_and(|voters| !voters.contains(id)))
                .collect();
            let from = voters.as_ref().and_then(|voters| rng.pick(voters).copied());
            match (shard, from, rng.pick(&others).copied()) {
                (Some(shard), Some(from), Some(to)) => {
                    let outcome = cluster.move_replica(shard, from, to).await;
                    format!("move {shard} {from} -> {to}: {outcome:?}")
                }
                _ => "move: nowhere".to_owned(),
            }
        }
        _ => {
            let pause = Duration::from_millis(rng.between(10, 2000));
            cluster.inquire();
            SimRuntime::sleep(pause).await;
            format!("inquire, pause {pause:?}")
        }
    };
    Ok(event)
}

/// Checks what every run must satisfy: under `flush`, an acknowledged
/// write may be lost only to a power loss before its replicas synced it.
fn check(seed: u64, run: &Run, flush: Flush) {
    let unsynced_for = match flush {
        Flush::Every(period) => period,
        Flush::EachAppend | _ => Duration::ZERO,
    };
    let may_be_lost = |key: &[u8]| {
        run.acked_at.get(key).is_some_and(|acked| {
            run.power_losses
                .iter()
                .any(|lost| *lost >= *acked && *lost <= acked.saturating_add(unsynced_for))
        })
    };
    let mut shards: BTreeMap<ShardId, &ShardState> = BTreeMap::new();
    for (id, holdings) in &run.states {
        for state in holdings.shards() {
            let first = *shards.entry(state.shard().id()).or_insert(state);
            assert_eq!(
                state,
                first,
                "seed {seed}: {id} diverged on {}",
                state.shard()
            );
        }
    }
    let tiles = ShardMap::from_shards(
        SpaceId::DEFAULT,
        shards.values().map(|state| state.shard().clone()),
    );
    assert!(
        tiles.is_some(),
        "seed {seed}: the shards do not hold every key once: {:?}",
        shards
            .values()
            .map(|state| state.shard().to_string())
            .collect::<Vec<_>>()
    );
    let holder = |key: &[u8]| {
        shards
            .values()
            .find(|state| state.shard().keys().contains(key))
            .expect("a shard holds every key")
    };
    for key in &run.acked {
        assert!(
            holder(key).kv().get(key).unwrap().is_some() || may_be_lost(key),
            "seed {seed}: acknowledged write {} was lost\n{}",
            String::from_utf8_lossy(key),
            run.trace.join("\n")
        );
    }
    for (key, _) in shards
        .values()
        .flat_map(|state| state.kv().iter().map(Result::unwrap))
    {
        assert!(
            run.acked.contains(&*key) || run.unknown.contains(&*key),
            "seed {seed}: {} appeared without a write",
            String::from_utf8_lossy(&key)
        );
    }
}

//= docs/cluster.md#durability
//# A `cft` space syncs every write to the disks of a majority before it
//# answers.
#[test]
fn random_faults_never_lose_an_acknowledged_write() {
    let mut acked = 0;
    let mut split = 0;
    let mut faults = BTreeSet::new();
    let runs = each_seed(&seeds(), |seed| {
        let run = run(seed, Flush::EachAppend);
        check(seed, &run, Flush::EachAppend);
        (run.acked.len(), run.trace)
    })
    .expect("every seed's run");
    for (acked_here, trace) in runs {
        acked += acked_here;
        for event in &trace {
            let kind = event.split_whitespace().nth(1).unwrap_or_default();
            if [
                "crash",
                "power-off",
                "restart",
                "isolate",
                "join",
                "leave",
                "split",
                "move",
            ]
            .contains(&kind)
            {
                let _: bool = faults.insert(kind.to_owned());
            }
            if kind == "split" && event.ends_with("Acked") {
                split += 1;
            }
        }
    }
    assert!(acked > 0, "some writes succeed");
    assert!(split > 0, "some splits succeed");
    assert_eq!(
        faults.len(),
        8,
        "replicas crashed, lost power, restarted, were cut off, joined, left and moved, shards split: {faults:?}"
    );
}

/// How often the logs sync in [`logs_synced_every_so_often_lose_only_what_a_power_loss_caught`].
const PERIOD: Duration = Duration::from_millis(100);

//= docs/cluster.md#durability
//# a power loss of a majority in between loses it
#[test]
fn logs_synced_every_so_often_lose_only_what_a_power_loss_caught() {
    let flush = Flush::Every(PERIOD);
    let runs = each_seed(&seeds(), |seed| {
        let run = run(seed, flush);
        check(seed, &run, flush);
        run.acked.len()
    })
    .expect("every seed's run");
    assert!(runs.iter().sum::<usize>() > 0, "some writes succeed");
}

//= docs/architecture.md#how-it-is-checked
//# a failure repeats from its seed
#[test]
fn the_same_seed_replays_the_same_run() {
    let seed = seeds().first().copied().unwrap_or(0);
    let first = run(seed, Flush::EachAppend);
    let second = run(seed, Flush::EachAppend);
    assert_eq!(first.trace, second.trace, "same steps and outcomes");
    assert_eq!(first, second, "same end state");
}

#[test]
fn writes_and_chores_go_to_the_leader() {
    SimRuntime::with_seed(1).block_on(async {
        let mut cluster = Cluster::start(1, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let leader = cluster.leader().unwrap();
        let routes = cluster.routes();
        assert_eq!(routes.len(), 3, "every replica");
        for (id, route, duty) in routes {
            if id == leader {
                assert_eq!((route, duty), (Route::Here, Duty::Mine), "the leader");
            } else {
                assert_eq!(
                    (route, duty),
                    (Route::Leader(leader), Duty::Others),
                    "follower {id}"
                );
            }
        }
        cluster.shutdown().unwrap();
    });
}

#[test]
fn a_follower_that_missed_purged_entries_catches_up_from_a_snapshot() {
    SimRuntime::with_seed(1).block_on(async {
        let mut cluster = Cluster::start(1, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let behind = cluster
            .ids()
            .into_iter()
            .find(|id| Some(*id) != cluster.leader())
            .unwrap();
        cluster.crash(behind).unwrap();
        let mut acked = BTreeSet::new();
        for index in 0..120_u32 {
            let key = index.to_le_bytes().to_vec();
            if cluster
                .write(WriteBatch::new().put(key.clone(), b"v".to_vec()))
                .await
                == Outcome::Acked
            {
                let _: bool = acked.insert(key);
            }
        }
        let leader = cluster
            .statuses()
            .into_iter()
            .find(|(id, _)| Some(*id) == cluster.leader())
            .unwrap()
            .1;
        assert!(
            leader.snapshot().is_some(),
            "the leader purged its log: {leader:?}"
        );
        cluster.restart(behind).unwrap();
        cluster.settle().await.unwrap();
        let (_, caught_up) = cluster
            .statuses()
            .into_iter()
            .find(|(id, _)| *id == behind)
            .unwrap();
        assert!(
            caught_up.snapshot().is_some(),
            "installed a snapshot: {caught_up:?}"
        );
        let states = cluster.states().unwrap();
        assert_eq!(states.get(&behind), states.values().next(), "caught up");
        for key in &acked {
            assert!(states[&behind].get(key).is_some(), "has every write");
        }
        cluster.shutdown().unwrap();
    });
}

#[test]
fn a_cut_off_leader_cannot_commit_and_its_writes_never_appear() {
    SimRuntime::with_seed(2).block_on(async {
        let mut cluster = Cluster::start(2, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let old = cluster.leader().unwrap();
        cluster.isolate(old);
        // Only the cut-off leader takes this write; it cannot reach a quorum.
        let cut_off = cluster
            .write_to(old, WriteBatch::new().put(b"lost".to_vec(), b"v".to_vec()))
            .await;
        assert!(cut_off != Outcome::Acked, "no quorum, no ack: {cut_off:?}");
        SimRuntime::sleep(Duration::from_secs(2)).await;
        let outcome = cluster
            .write(WriteBatch::new().put(b"kept".to_vec(), b"v".to_vec()))
            .await;
        assert!(
            outcome == Outcome::Acked,
            "the majority elects a new leader: {outcome:?}"
        );
        cluster.settle().await.unwrap();
        let states = cluster.states().unwrap();
        for state in states.values() {
            assert!(state.get(b"kept").is_some(), "the majority's write");
            assert!(state.get(b"lost").is_none(), "the minority's write is gone");
        }
        cluster.shutdown().unwrap();
    });
}

//= docs/cluster.md#durability
//# A `cft` space syncs every write to the disks of a majority before it
//# answers.
#[test]
fn every_acknowledged_write_survives_a_full_cluster_restart() {
    SimRuntime::with_seed(3).block_on(async {
        let mut cluster = Cluster::start(3, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let mut acked = Vec::new();
        for index in 0..60_u32 {
            let key = index.to_le_bytes().to_vec();
            if cluster
                .write(WriteBatch::new().put(key.clone(), b"v".to_vec()))
                .await
                == Outcome::Acked
            {
                acked.push(key);
            }
        }
        assert!(!acked.is_empty(), "writes succeed");
        for id in cluster.ids() {
            cluster.crash(id).unwrap();
        }
        for id in cluster.ids() {
            cluster.restart(id).unwrap();
        }
        cluster.settle().await.unwrap();
        let leader = cluster.leader().unwrap();
        let statuses = cluster.statuses();
        let term = statuses.first().unwrap().1.term();
        assert!(term > 1, "the restart elected a new leader: {statuses:?}");
        for (_, status) in &statuses {
            assert_eq!(status.leader(), Some(leader), "one leader: {statuses:?}");
            assert_eq!(status.term(), term, "one term: {statuses:?}");
            assert_eq!(
                status.last_log(),
                status.applied(),
                "applied everything logged: {statuses:?}"
            );
        }
        let read = cluster
            .read(|state| acked.iter().all(|key| state.get(key).unwrap().is_some()))
            .await;
        assert_eq!(read, Some(true), "a linearizable read sees every write");
        cluster.shutdown().unwrap();
    });
}

/// A quorum that lost power while the third voter was cut
/// off forgot what it acknowledged: it revives the shard only with every
/// voter, and the one that kept the write keeps it for all.
#[test]
fn a_quorum_that_forgot_waits_for_the_voter_that_kept_the_write() {
    SimRuntime::with_seed(4).block_on(async {
        let mut cluster = Cluster::start(4, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        // Long enough that nothing below is synced by the timer.
        cluster.set_flush(Flush::Every(Duration::from_secs(60)));
        let kept = cluster
            .write(WriteBatch::new().put(b"kept".to_vec(), b"v".to_vec()))
            .await;
        assert_eq!(kept, Outcome::Acked, "a write");
        let lost = cluster
            .write(WriteBatch::new().put(b"lost".to_vec(), b"v".to_vec()))
            .await;
        assert_eq!(lost, Outcome::Acked, "a write");
        SimRuntime::sleep(Duration::from_millis(500)).await;
        let ids = cluster.ids();
        let (survivor, others) = ids.split_last().unwrap();
        cluster.isolate(*survivor);
        for id in others {
            cluster.lose_power(*id).unwrap();
        }
        for id in others {
            cluster.restart(*id).unwrap();
        }
        // The two forgot, and wait for the third.
        SimRuntime::sleep(Duration::from_secs(5)).await;
        let waiting = cluster
            .write(WriteBatch::new().put(b"waiting".to_vec(), b"v".to_vec()))
            .await;
        assert_ne!(waiting, Outcome::Acked, "no quorum takes a write");
        cluster.heal();
        cluster.settle().await.unwrap();
        let after = cluster
            .write(WriteBatch::new().put(b"after".to_vec(), b"v".to_vec()))
            .await;
        assert_eq!(after, Outcome::Acked, "the revived shard writes");
        cluster.settle().await.unwrap();
        let states = cluster.states().unwrap();
        let first = states.values().next().unwrap();
        for (id, state) in &states {
            assert_eq!(state, first, "{id} ends like the others");
            for key in [&b"kept"[..], b"lost", b"after"] {
                assert!(state.get(key).is_some(), "{id} holds {key:?}");
            }
        }
        cluster.shutdown().unwrap();
    });
}

#[test]
fn a_replica_that_goes_wrong_does_not_go_unseen() {
    SimRuntime::with_seed(3).block_on(async {
        let mut cluster = Cluster::start(3, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let write = |key: &str| cluster.write(WriteBatch::new().put(key, "1"));
        assert_eq!(write("a").await, Outcome::Acked);
        // Those who took an image while they were asked are asked again only
        // once the leader lost its patience.
        SimRuntime::sleep(Duration::from_secs(12)).await;
        let node = NodeId::new(2);
        let wrong = WriteBatch::new().put("a", "2");
        cluster.errs(node, ShardId::FIRST, wrong).unwrap();
        assert_eq!(write("b").await, Outcome::Acked);
        SimRuntime::sleep(Duration::from_secs(2)).await;
        let settled = cluster.settle().await;
        assert!(
            matches!(settled, Err(SimError::Unlike { node: found, .. }) if found == node),
            "{settled:?}"
        );
    });
}
