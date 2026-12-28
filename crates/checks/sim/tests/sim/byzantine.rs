//! Isolation on a Byzantine fault tolerant shard, while one member of its
//! committee lies: concurrent transactions append to lists and read them
//! through a client that believes only what enough members say alike, and
//! [`oleaph_history`] looks for a history that no serial order of the
//! committed transactions explains, as `isolation/main.rs` does for a crash
//! fault tolerant cluster.
//!
//! Each seed picks a liar and its lie: values no one wrote, writes said
//! to apply that did not, writes in the client's name it never signed, or
//! silence. The links between members are lost, delayed and cut besides.
//! Snapshots of every list are read as of the moment they are asked for,
//! while the transactions run, and take their place in the same order.
//! No lie may show in what the client saw, and no forged write may apply.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use futures_util::future::join_all;
use oleaph_client::{Client, Coordinator, Snapshot, Transacted};
use oleaph_consensus::NodeId;
use oleaph_history::{Checked, Element, Fate, History, Key, Txn, check};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::{Cluster, Committee, Faults, Lie, Rng, SimClock, each_seed};
use openraft_rt_sim::SimRuntime;

const DEFAULT_SEEDS: u64 = 4;
const STEPS: u64 = 30;
/// The keys, first and last.
const KEYS: (u64, u64) = (0, 3);
/// How many transactions run at once.
const CONCURRENT: u64 = 3;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;
/// How long a member is cut off.
const CUT: Duration = Duration::from_secs(3);
/// How many times the last read is tried before the committee is taken
/// to be stuck.
const LAST_TRIES: u32 = 10;
/// Every lie, one per seed in turn.
const LIES: [Lie; 4] = [Lie::Values, Lie::Results, Lie::Impersonation, Lie::Silence];

fn seeds() -> Vec<u64> {
    oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap()
}

fn key(index: u64) -> Vec<u8> {
    format!("list/{index}").into_bytes()
}

/// A list as a value: its elements, eight bytes each.
fn encode(list: &[Element]) -> Vec<u8> {
    list.iter()
        .flat_map(|element| element.value().to_le_bytes())
        .collect()
}

fn decode(value: Option<&[u8]>) -> Vec<Element> {
    value
        .unwrap_or_default()
        .chunks_exact(8)
        .map(|bytes| Element::new(u64::from_le_bytes(bytes.try_into().unwrap())))
        .collect()
}

/// One step a transaction plans: read a key's list, or append an element
/// to it (which reads it first).
#[derive(Debug, Clone, Copy)]
enum Step {
    Read(u64),
    Append(u64, Element),
}

/// Plans transactions: about a third of them only read.
struct Planner {
    next: u64,
}

impl Planner {
    fn plan(&mut self, rng: &mut Rng) -> Vec<Step> {
        let reading = rng.chance(333);
        (0..rng.between(1, 3))
            .map(|_| {
                let index = rng.between(KEYS.0, KEYS.1);
                if reading || rng.chance(400) {
                    Step::Read(index)
                } else {
                    self.next = self.next.checked_add(1).unwrap();
                    Step::Append(index, Element::new(self.next))
                }
            })
            .collect()
    }
}

/// How a client saw a transaction end.
const fn fate(outcome: Transacted) -> Fate {
    match outcome {
        Transacted::Committed(_) => Fate::Committed,
        Transacted::Unknown => Fate::Unknown,
        Transacted::Aborted | Transacted::Rejected | _ => Fate::Aborted,
    }
}

type SimClient<'committee> = Client<&'committee Committee, SimClock>;

/// Runs `steps` on the committee's shard, recording what it saw.
async fn run_plan(client: &SimClient<'_>, committee: &Committee, steps: Vec<Step>) -> (Txn, Fate) {
    let mut seen = Txn::new();
    let mut txn = Coordinator::new(client).begin(committee.space());
    for step in steps {
        let (index, appended) = match step {
            Step::Read(index) => (index, None),
            Step::Append(index, element) => (index, Some(element)),
        };
        let Ok(value) = txn.get(&key(index)).await else {
            return (seen, Fate::Aborted);
        };
        let mut list = decode(value.as_deref());
        seen.read(Key::new(index), list.clone());
        if let Some(element) = appended {
            seen.append(Key::new(index), element);
            list.push(element);
            if txn.put(&key(index), encode(&list)).await.is_err() {
                return (seen, Fate::Aborted);
            }
        }
    }
    (seen, fate(Box::pin(txn.commit()).await))
}

/// A few transactions at once.
async fn concurrently(
    client: &SimClient<'_>,
    committee: &Committee,
    planner: &mut Planner,
    rng: &mut Rng,
    history: &mut History,
) {
    let plans: Vec<Vec<Step>> = (0..CONCURRENT).map(|_| planner.plan(rng)).collect();
    let ended = join_all(
        plans
            .into_iter()
            .map(|steps| run_plan(client, committee, steps)),
    )
    .await;
    for (txn, fate) in ended {
        let _index = history.record(txn, fate);
    }
}

/// Reads every list as of now, while others write: a transaction that only
/// reads, which commits whenever it is answered.
async fn look(client: &SimClient<'_>, committee: &Committee) -> Option<Txn> {
    let snapshot = Snapshot::now(client, committee.space());
    let lists = snapshot.values((KEYS.0..=KEYS.1).map(key)).await.ok()?;
    let mut seen = Txn::new();
    for (index, value) in (KEYS.0..=KEYS.1).zip(lists) {
        seen.read(Key::new(index), decode(value.as_deref()));
    }
    Some(seen)
}

/// Cuts `member`, if any, off from the other members for [`CUT`].
async fn cut_off(committee: &Committee, member: Option<NodeId>) {
    let Some(member) = member else {
        return;
    };
    committee.isolate(member);
    SimRuntime::sleep(CUT).await;
    committee.heal();
}

/// A seed's checked history, and how many duplicated messages arrived in
/// its run.
fn run(seed: u64) -> (Checked, u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 4, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        // Each member lies in turn, every lie in turn: the first member,
        // whom clients ask first, in the first seeds.
        let (liar, lie) = cluster
            .ids()
            .into_iter()
            .flat_map(|id| LIES.map(|lie| (id, lie)))
            .cycle()
            .nth(usize::try_from(seed).unwrap())
            .unwrap();
        let committee = Committee::charter(&cluster, seed, Some((liar, lie)))
            .await
            .unwrap();
        // The committee keeps what a client learns: the cluster's work is
        // done.
        cluster.shutdown().unwrap();
        let client = committee.client(seed);
        assert!(client.learn().await, "seed {seed}: the client learns");
        let mut planner = Planner { next: 0 };
        let mut history = History::new();
        let mut looks = 0_u64;
        for _ in 0..STEPS {
            // Now and then a member is cut off for a while as transactions
            // run: with a silent liar, the committee waits until it is back.
            let cut = rng
                .chance(150)
                .then(|| *rng.pick(&committee.members()).unwrap());
            let cutting = cut_off(&committee, cut);
            let running = concurrently(&client, &committee, &mut planner, &mut rng, &mut history);
            let looking = look(&client, &committee);
            let ((), (), looked) = futures_util::future::join3(running, cutting, looking).await;
            if let Some(txn) = looked {
                looks = looks.saturating_add(1);
                let _index = history.record(txn, Fate::Committed);
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        // A last read of every key, so that each key's order is known up
        // to its last version. It commits once the committee caught up.
        let mut last = None;
        for _ in 0..LAST_TRIES {
            let reads = (KEYS.0..=KEYS.1).map(Step::Read).collect();
            let (txn, fate) = Box::pin(run_plan(&client, &committee, reads)).await;
            let ended = fate == Fate::Committed;
            let _index = history.record(txn, fate);
            if ended {
                last = Some(fate);
                break;
            }
        }
        assert_eq!(last, Some(Fate::Committed), "seed {seed}: the last read");
        assert!(
            looks.saturating_mul(2) > STEPS,
            "seed {seed}: most snapshots are answered: {looks}"
        );
        assert_eq!(
            committee.forged().await,
            [],
            "seed {seed}: no forged write applied"
        );
        assert_eq!(
            committee.refused() > 0,
            lie == Lie::Impersonation,
            "seed {seed}: only an impersonator forges writes"
        );
        let checked = check(&history)
            .unwrap_or_else(|violations| panic!("seed {seed} ({lie:?}): {violations}"));
        (checked, committee.echoes())
    })
}

//= docs/architecture.md#consensus
//# With `3f + 1` members, the shard stays correct even if `f` of them fail or
//# lie.
#[test]
fn a_lying_member_cannot_break_serializability() {
    let seeds = seeds();
    let runs: Vec<(Checked, u64)> = each_seed(&seeds, run).expect("every seed's run");
    // Clients' requests and members' messages arrived twice now and then:
    // a copy applied as a new write would show in the history. A short run
    // may see none, so the count is over every seed: more than one a run.
    let echoes: u64 = runs.iter().map(|(_, echoes)| echoes).sum();
    let count = u64::try_from(runs.len()).unwrap();
    assert!(
        echoes > count,
        "duplicates arrived: {echoes} in {count} runs"
    );
    for (seed, (run, _)) in seeds.iter().zip(&runs) {
        assert!(
            run.committed() > 1,
            "seed {seed}: transactions commit: {run:?}"
        );
    }
}
