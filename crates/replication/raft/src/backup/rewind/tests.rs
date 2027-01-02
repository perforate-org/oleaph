//! Shards rewound to a moment, against what the replicas that applied the
//! same logs read as of it.
#![expect(
    clippy::arithmetic_side_effects,
    clippy::wildcard_enum_match_arm,
    reason = "test code: small numbers, and any other outcome fails the test"
)]

use oleaph_levels::{self as levels, Course, Release};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_cft::{Entry, Fast, FastId, GivenUp, Index, Machine as _, Payload, Term};
use oleaph_shard::{Epoch, Shard, ShardId, ShardState, ShardStateOn, SpaceId, Split};
use oleaph_storage::{
    AnyMedium, Command, Deadline, Decide, Decision, Digest, Draft, Editions, Install, Lineup,
    Listed, Modules, Moments, Outcome, Outline, Part, Prepare, Primary, Revision, TxnId, Version,
    WriteBatch,
};
use proptest::prelude::*;

use super::{Played, Rewind, Unplayable};
use crate::backup::Backup;
use crate::config::Drive;
use crate::layout::Layout;
use crate::proposal::Proposal;
use crate::replica::cft::machine::herald::testing::{DRAWN, chat, install, say};
use crate::replica::cft::machine::{Ground, Held, Heralds, Nursery, ShardMachine};
use crate::replica::cft::order::Order;
use crate::snapshot::SnapshotBytes;

const FIRST: ShardId = ShardId::new(1);
const SECOND: ShardId = ShardId::new(2);
const THIRD: ShardId = ShardId::new(3);
/// Where a split cuts a shard: `c` and `d` go right.
const MIDDLE: &str = "c";
const KEYS: [&str; 4] = ["a", "b", "c", "d"];
const DEADLINE: Deadline = Deadline::from_millis(1_000_000);
/// What every shard is founded on.
const START: Course = Course::first(Release::OURS);
const FAR: u64 = 100_000;

const fn moment(nanos: u64) -> Deadline {
    Deadline::from_nanos(nanos)
}

/// A shard as a replica holds it, and its log after `start`.
struct Live {
    machine: ShardMachine,
    start: u64,
    log: Vec<Entry>,
}

/// The shards of a cluster, each a replica's.
struct Cluster {
    _root: tempfile::TempDir,
    layout: Layout,
    nursery: Nursery,
    shards: BTreeMap<ShardId, Live>,
}

impl Cluster {
    /// The first two shards, founded, each of every key.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut cluster = Self {
            layout: Layout::open(root.path()).unwrap(),
            _root: root,
            nursery: Nursery::driven(Drive::Runtime),
            shards: BTreeMap::new(),
        };
        cluster.open(FIRST, 1);
        cluster.open(SECOND, 1);
        cluster
    }

    fn open(&mut self, shard: ShardId, start: u64) {
        let home = self.layout.home(shard);
        std::fs::create_dir_all(home.log()).unwrap();
        let ground = Ground::new(home, self.nursery.clone(), Heralds::default());
        let live = Live {
            machine: ShardMachine::open(ground, shard).unwrap(),
            start,
            log: Vec::new(),
        };
        drop(self.shards.insert(shard, live));
    }

    fn live(&mut self, shard: ShardId) -> &mut Live {
        self.shards.get_mut(&shard).unwrap()
    }

    fn now(&self, shard: ShardId) -> u64 {
        self.shards[&shard]
            .machine
            .read(|state| state.kv().now().nanos())
    }

    /// Splits the first shard, unless a transaction holds it.
    fn split(&mut self) {
        let split = Proposal::split(Split::new(MIDDLE, THIRD, Epoch::ZERO)).unwrap();
        let order = Order::Split(
            Deadline::ZERO,
            split,
            oleaph_cft::Members::new([].into(), [].into()),
        );
        let live = self.live(FIRST);
        let _split = live.append(Payload::Command(order.encode().unwrap().into()));
        let at = live.last();
        let halved = live
            .machine
            .read(|state| state.shard().epoch() != Epoch::ZERO);
        if halved {
            let _planted = self.layout.plant_snapshot(THIRD).unwrap();
            self.open(THIRD, at);
        }
    }

    /// The shard that holds `key` of the first shard's.
    fn holder(&self, key: &str) -> ShardId {
        let split = self.shards.contains_key(&THIRD);
        if split && key >= MIDDLE { THIRD } else { FIRST }
    }

    /// A command of every shard long after everything else.
    fn close(&mut self) {
        for live in self.shards.values_mut() {
            let _ticked = live.order(Command::Tick, FAR);
        }
    }

    /// A rewind to `to`, from the founding, that played every log.
    fn rewound(&self, to: u64) -> Rewind {
        let mut rewind = Rewind::to(moment(to));
        for shard in [FIRST, SECOND] {
            rewind.found(Shard::whole(SpaceId::DEFAULT, shard), Index::new(1), START);
        }
        self.play(&mut rewind);
        rewind
    }

    fn play(&self, rewind: &mut Rewind) {
        for (&shard, live) in &self.shards {
            for (index, entry) in (live.start + 1..).zip(&live.log) {
                let _played = rewind.play(shard, Index::new(index), entry).unwrap();
            }
        }
    }

    /// What each key of each shard was as of `at`, as its replica reads it.
    fn as_of(&self, at: u64) -> BTreeMap<(bool, String), Option<Vec<u8>>> {
        let first = KEYS.map(|key| (self.holder(key), false, key));
        let second = KEYS.map(|key| (SECOND, true, key));
        first
            .into_iter()
            .chain(second)
            .map(|(shard, other, key)| {
                let value = self.shards[&shard].machine.read(|state| {
                    let view = state.kv().as_of(moment(at)).unwrap();
                    view.get(key.as_bytes()).unwrap().map(Cow::into_owned)
                });
                ((other, key.to_owned()), value)
            })
            .collect()
    }
}

impl Live {
    fn last(&self) -> u64 {
        self.start + u64::try_from(self.log.len()).unwrap()
    }

    /// Appends an entry, and applies it as a replica does.
    fn append(&mut self, payload: Payload) -> Option<oleaph_shard::Applied> {
        let index = Index::new(self.last() + 1);
        let applied = match &payload {
            Payload::Command(command) => Some(self.machine.apply(index, command).unwrap()),
            Payload::Fast(fast) => Some(self.machine.apply_fast(index, fast).unwrap()),
            Payload::Drop(id) => {
                self.machine.withhold(index, *id);
                None
            }
            _ => None,
        };
        self.log.push(Entry::new(Term::ZERO, payload));
        applied
    }

    fn order(&mut self, command: Command, now: u64) -> Option<Outcome> {
        let order = encoded(command, now);
        match self.append(Payload::Command(order.into()))? {
            oleaph_shard::Applied::Data(outcome) => Some(outcome),
            other => panic!("not of the shard: {other:?}"),
        }
    }

    fn put(&mut self, key: &str, value: &str, now: u64) {
        let batch = WriteBatch::new().put(key, value);
        let order = encoded(Command::Kv(batch), now);
        let _applied = self.append(Payload::Command(order.into()));
    }

    fn image(&self) -> SnapshotBytes {
        let held = Held::founding(
            START,
            self.machine.applied(),
            oleaph_cft::Members::new([].into(), [].into()),
            BTreeMap::new(),
        );
        self.machine
            .read(|state| SnapshotBytes::encode(&held, state).unwrap())
    }
}

fn encoded(command: Command, now: u64) -> Vec<u8> {
    let proposal = Proposal::new(command, moment(now)).unwrap();
    Order::Command(proposal).encode().unwrap()
}

fn fast(id: FastId, key: &str, value: &str, now: u64) -> Fast {
    let batch = Command::Kv(WriteBatch::new().put(key, value));
    Fast::new(id, [key.into()], encoded(batch, now))
}

/// A transaction that writes `key` on each of the first two shards.
struct Across {
    id: u128,
    key: &'static str,
}

impl Across {
    fn primary(&self) -> Primary {
        Primary::new(SpaceId::DEFAULT, self.key)
    }

    fn part(&self, on: u8) -> Part {
        let mut draft = Draft::new(Version::ZERO);
        draft.put(self.key, format!("t{}.{on}", self.id));
        draft.into_part(SpaceId::DEFAULT)
    }

    fn prepare(&self, on: u8) -> Command {
        let digests = [0, 1].map(|each| self.part(each).digest().unwrap());
        Command::Prepare(Prepare::new(
            TxnId::new(self.id),
            self.primary(),
            DEADLINE,
            Outline::of(digests).unwrap(),
            self.part(on),
        ))
    }

    fn decide(&self, decision: Decision) -> Command {
        let id = TxnId::new(self.id);
        Command::Decide(Decide::new(id, self.primary(), DEADLINE, decision))
    }
}

/// The moment `outcome` prepared or committed at.
fn stamped(outcome: Option<Outcome>) -> Option<Deadline> {
    match outcome? {
        Outcome::Prepared { moments, .. } => Some(moments.first().before()),
        Outcome::Decided(at) => Some(at.moment()),
        _ => None,
    }
}

/// What each key of `backup` holds, as [`Cluster::as_of`] tells it.
fn values(backup: &Backup) -> BTreeMap<(bool, String), Option<Vec<u8>>> {
    let holds = |state: &&ShardState, other: bool, key: &str| {
        (state.shard().id() == SECOND) == other
            && state
                .shard()
                .keys()
                .iter()
                .any(|span| span.contains(key.as_bytes()))
    };
    [false, true]
        .into_iter()
        .flat_map(|other| KEYS.map(|key| (other, key)))
        .map(|(other, key)| {
            let state = backup.shards().find(|state| holds(state, other, key));
            let value = state.unwrap().kv().get(key.as_bytes()).unwrap();
            ((other, key.to_owned()), value.map(Cow::into_owned))
        })
        .collect()
}

#[test]
fn a_shard_is_rewound_to_between_two_writes() {
    let mut cluster = Cluster::new();
    cluster.live(FIRST).put("a", "1", 10);
    cluster.live(FIRST).put("a", "2", 20);
    cluster.close();
    for (to, expected) in [(9, None), (10, Some("1")), (19, Some("1")), (20, Some("2"))] {
        let backup = cluster.rewound(to).finish().unwrap();
        let value = values(&backup)[&(false, "a".to_owned())].clone();
        assert_eq!(value.as_deref(), expected.map(str::as_bytes), "to {to}");
    }
}

/// What a call drew from is in the log, so a rewind comes to the same.
#[test]
fn a_call_that_drew_random_values_draws_the_same_when_rewound() {
    let mut cluster = Cluster::new();
    let live = cluster.live(FIRST);
    let _installed = live.order(install(), 10);
    let called = live.order(say("draw"), 20);
    assert!(matches!(called, Some(Outcome::Called { .. })), "{called:?}");
    let drawn = cluster.shards[&FIRST].machine.read(|state| {
        let value = state.kv().get(DRAWN.as_bytes()).unwrap();
        value.map(Cow::into_owned).unwrap()
    });
    assert_eq!(drawn.len(), 32, "from the bytes of the log: {drawn:?}");
    cluster.close();
    let backup = cluster.rewound(20).finish().unwrap();
    let first = backup.shards().find(|state| state.shard().id() == FIRST);
    let again = first.unwrap().kv().get(DRAWN.as_bytes()).unwrap();
    assert_eq!(again.as_deref(), Some(drawn.as_slice()));
}

#[test]
fn a_new_cluster_starts_after_every_entry_of_the_old() {
    let mut cluster = Cluster::new();
    cluster.live(FIRST).put("a", "1", 10);
    cluster.live(FIRST).put("a", "2", 20);
    cluster.close();
    let backup = cluster.rewound(10).finish().unwrap();
    let last = cluster.live(FIRST).last();
    let ends = [last, cluster.live(SECOND).last()];
    let states = backup.shards().cloned();
    assert_eq!(backup, Backup::new(states.zip(ends)));
}

#[test]
fn a_transaction_a_shard_hears_of_late_is_there_on_every_shard_or_none() {
    let mut cluster = Cluster::new();
    let across = Across { id: 7, key: "a" };
    let one = stamped(cluster.live(FIRST).order(across.prepare(0), 10));
    let two = stamped(cluster.live(SECOND).order(across.prepare(1), 14));
    let past = one.max(two).unwrap().next();
    let commit = across.decide(Decision::Commit(Moments::since(past)));
    // Past the order's own moment, and the primary's clock.
    let at = stamped(cluster.live(FIRST).order(commit, 11)).unwrap();
    assert_eq!(at, moment(15));
    cluster.live(SECOND).put("b", "1", 30);
    let told = across.decide(Decision::Committed(at));
    assert_eq!(stamped(cluster.live(SECOND).order(told, 31)), Some(at));
    cluster.close();
    for to in 10..32 {
        let restored = values(&cluster.rewound(to).finish().unwrap());
        assert_eq!(restored, cluster.as_of(to), "to {to}");
        let holds = |other| restored[&(other, "a".to_owned())].is_some();
        assert_eq!([holds(false), holds(true)], [to >= 15; 2], "to {to}");
    }
}

#[test]
fn a_split_makes_the_new_shard_unless_an_image_did() {
    let mut cluster = Cluster::new();
    cluster.live(FIRST).put("d", "1", 10);
    cluster.split();
    cluster.live(THIRD).put("d", "2", 20);
    let image = cluster.live(THIRD).image();
    cluster.live(THIRD).put("d", "3", 30);
    cluster.close();
    for (to, expected) in [(10, "1"), (20, "2"), (30, "3")] {
        let restored = values(&cluster.rewound(to).finish().unwrap());
        let value = restored[&(false, "d".to_owned())].clone();
        assert_eq!(value.as_deref(), Some(expected.as_bytes()), "to {to}");
    }
    // The image is further than the split, and stays.
    let mut rewind = Rewind::to(moment(25));
    rewind.start(&image).unwrap();
    for shard in [FIRST, SECOND] {
        rewind.found(Shard::whole(SpaceId::DEFAULT, shard), Index::new(1), START);
    }
    let entry = cluster.live(THIRD).log[0].clone();
    let known = Index::new(cluster.live(THIRD).start + 1);
    assert_eq!(rewind.play(THIRD, known, &entry), Ok(Played::Known));
    cluster.play(&mut rewind);
    let restored = rewind.finish().unwrap();
    assert_eq!(restored, cluster.rewound(25).finish().unwrap());
}

#[test]
fn an_entry_of_a_shard_not_made_yet_plays_nothing() {
    let mut rewind = Rewind::to(moment(10));
    let entry = Entry::new(Term::ZERO, Payload::Blank);
    assert_eq!(
        rewind.play(THIRD, Index::new(4), &entry),
        Ok(Played::Unborn)
    );
    rewind.found(Shard::whole(SpaceId::DEFAULT, THIRD), Index::new(3), START);
    assert_eq!(
        rewind.play(THIRD, Index::new(4), &entry),
        Ok(Played::Before)
    );
    let late = Payload::Command(encoded(Command::Tick, 11).into());
    let late = Entry::new(Term::ZERO, late);
    assert_eq!(rewind.play(THIRD, Index::new(5), &late), Ok(Played::After));
    // Its moment is behind, but what came before it is not.
    let early = Payload::Command(encoded(Command::Tick, 9).into());
    let early = Entry::new(Term::ZERO, early);
    assert_eq!(rewind.play(THIRD, Index::new(9), &early), Ok(Played::After));
    assert!(rewind.finish().is_ok());
}

#[test]
fn a_rewind_goes_over_each_course_that_it_knows_the_level_of() {
    let take = |course| Payload::Command(Order::Course(course).encode().unwrap().into());
    let raised = START.then(levels::Step::Raise).unwrap();
    let mut cluster = Cluster::new();
    cluster.live(FIRST).put("a", "1", 10);
    let _none = cluster
        .live(FIRST)
        .append(take(raised.then(levels::Step::Lower).unwrap()));
    cluster.live(FIRST).put("a", "2", 20);
    cluster.close();
    for to in [10, 20] {
        let restored = values(&cluster.rewound(to).finish().unwrap());
        assert_eq!(restored, cluster.as_of(to), "to {to}");
    }
    let mut rewind = Rewind::to(moment(10));
    rewind.found(Shard::whole(SpaceId::DEFAULT, FIRST), Index::new(1), START);
    let index = Index::new(2);
    let entry = Entry::new(Term::ZERO, take(raised));
    let shard = FIRST;
    assert_eq!(
        rewind.play(shard, index, &entry),
        Err(Unplayable::Garbled { shard, index })
    );
}

/// Has no body.
#[derive(Debug)]
struct Bare;

impl Modules for Bare {
    fn fetch(&self, _digest: Digest) -> Option<Arc<[u8]>> {
        None
    }
}

#[test]
fn a_shard_that_calls_an_app_whose_body_is_gone_is_refused() {
    let _chat = install();
    let gone = Digest::component(b"gone");
    let apps = [(chat(), Listed::Recorded(Editions::new(gone)))];
    let lineup = Lineup::new(Revision::new(1), apps.into());
    let mut rewind = Rewind::to(moment(9)).reading_from(Arc::new(Bare));
    rewind.found(Shard::whole(SpaceId::DEFAULT, FIRST), Index::new(1), START);
    let mut play = |index, command, now| {
        let order = Payload::Command(encoded(command, now).into());
        rewind.play(FIRST, Index::new(index), &Entry::new(Term::ZERO, order))
    };
    let _installed = play(2, Command::Install(Install::Versions(lineup)), 1).unwrap();
    let called = play(3, say("hi"), 2);
    assert!(
        matches!(called, Err(Unplayable::Lacking { shard: FIRST, body, .. }) if body == gone),
        "{called:?}"
    );
}

#[test]
fn what_does_not_lead_to_the_moment_is_refused() {
    let mut cluster = Cluster::new();
    cluster.live(FIRST).put("a", "1", 10);
    let image = cluster.live(FIRST).image();
    let clock = moment(10);
    let shard = FIRST;
    assert_eq!(
        Rewind::to(moment(9)).start(&image),
        Err(Unplayable::Late { shard, clock })
    );
    let mut rewind = Rewind::to(moment(10));
    assert_eq!(rewind.start(&image), Ok(()), "as late as the moment");
    let tick = Payload::Command(encoded(Command::Tick, 10).into());
    let tick = Entry::new(Term::ZERO, tick);
    assert_eq!(
        rewind.play(FIRST, Index::new(4), &tick),
        Err(Unplayable::Gap {
            shard,
            next: Index::new(3),
            found: Index::new(4),
        })
    );
    assert_eq!(rewind.play(FIRST, Index::new(3), &tick), Ok(Played::Before));
    let garbled = Entry::new(Term::ZERO, Payload::Command(vec![9].into()));
    let index = Index::new(4);
    assert_eq!(
        rewind.play(FIRST, index, &garbled),
        Err(Unplayable::Garbled { shard, index })
    );
    assert_eq!(
        rewind.finish(),
        Err(Unplayable::Short { shard, clock }),
        "more may come at the clock's moment"
    );
    let damaged = SnapshotBytes::from_vec(vec![0]);
    let refused = Rewind::to(moment(10)).start(&damaged);
    assert!(matches!(refused, Err(Unplayable::Damaged(_))));
}

/// A step of a run of the cluster.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// A shard writes a key.
    Put(ShardId, usize),
    /// The same through the fast path, with one of a few ids, which its
    /// gateway may send again; or having given up on the one before.
    Fast(ShardId, usize, u64, bool),
    /// A leader drops a write on the fast path.
    Drop(ShardId, u64),
    /// Time passes for the leader of a shard.
    Pass(ShardId, u64),
    /// The first shard splits.
    Split,
    /// A transaction across both starts, on a key.
    Start(usize),
    /// It prepares its part on a shard.
    Prepare(u8),
    /// Its primary commits it, or aborts it.
    Commit,
    Abort,
    /// The second shard is told.
    Tell,
}

fn step() -> impl Strategy<Value = Step> {
    let shard = || prop_oneof![Just(FIRST), Just(SECOND), Just(THIRD)];
    prop_oneof![
        4 => (shard(), 0_usize..4).prop_map(|(shard, key)| Step::Put(shard, key)),
        3 => (shard(), 0_usize..4, 1_u64..5, any::<bool>())
            .prop_map(|(shard, key, id, quits)| Step::Fast(shard, key, id, quits)),
        1 => (shard(), 1_u64..5).prop_map(|(shard, id)| Step::Drop(shard, id)),
        4 => (shard(), 1_u64..6).prop_map(|(shard, by)| Step::Pass(shard, by)),
        1 => Just(Step::Split),
        2 => (0_usize..2).prop_map(Step::Start),
        4 => (0_u8..2).prop_map(Step::Prepare),
        3 => Just(Step::Commit),
        1 => Just(Step::Abort),
        3 => Just(Step::Tell),
    ]
}

/// The transaction under way: the moments its parts prepared at, and what
/// its primary decided.
struct Running {
    across: Across,
    prepared: [Option<Deadline>; 2],
    decided: Option<Decision>,
}

/// Runs `steps`, each shard's leader with a clock of its own.
fn ran(steps: &[Step]) -> Cluster {
    let mut cluster = Cluster::new();
    let mut clocks = BTreeMap::from([(FIRST, 1), (SECOND, 1), (THIRD, 1)]);
    let mut running: Option<Running> = None;
    for (id, &step) in (1_u128..).zip(steps) {
        let value = format!("p{id}");
        match (step, &mut running) {
            (Step::Put(shard, key), _) => {
                if let Some(live) = cluster.shards.get_mut(&shard) {
                    live.put(KEYS[key], &value, clocks[&shard]);
                }
            }
            (Step::Fast(shard, key, seq, quits), _) => {
                if let Some(live) = cluster.shards.get_mut(&shard) {
                    let write = fast(FastId::new(1, seq), KEYS[key], &value, clocks[&shard]);
                    let given_up = GivenUp::from_iter(quits.then_some(seq - 1));
                    let _applied = live.append(Payload::Fast(write.giving_up(given_up)));
                }
            }
            (Step::Drop(shard, seq), _) => {
                if let Some(live) = cluster.shards.get_mut(&shard) {
                    let _none = live.append(Payload::Drop(FastId::new(1, seq)));
                }
            }
            (Step::Pass(shard, by), _) => *clocks.get_mut(&shard).unwrap() += by,
            (Step::Split, _) if !cluster.shards.contains_key(&THIRD) => cluster.split(),
            (Step::Start(key), None) => {
                running = Some(Running {
                    across: Across { id, key: KEYS[key] },
                    prepared: [None; 2],
                    decided: None,
                });
            }
            (
                Step::Prepare(on),
                Some(Running {
                    across,
                    prepared,
                    decided: None,
                }),
            ) => {
                let shard = [FIRST, SECOND][usize::from(on)];
                let prepare = across.prepare(on);
                let outcome = cluster.live(shard).order(prepare, clocks[&shard]);
                prepared[usize::from(on)] = stamped(outcome);
            }
            (
                Step::Commit,
                Some(Running {
                    across,
                    prepared: [Some(one), Some(two)],
                    decided: decided @ None,
                }),
            ) => {
                let past = (*one).max(*two).next();
                let commit = across.decide(Decision::Commit(Moments::since(past)));
                let at = stamped(cluster.live(FIRST).order(commit, clocks[&FIRST]));
                *decided = Some(Decision::Committed(at.unwrap()));
            }
            (
                Step::Abort,
                Some(Running {
                    across,
                    decided: decided @ None,
                    ..
                }),
            ) => {
                let abort = across.decide(Decision::Abort);
                let _aborted = cluster.live(FIRST).order(abort, clocks[&FIRST]);
                *decided = Some(Decision::Abort);
            }
            (
                Step::Tell,
                Some(Running {
                    across,
                    decided: Some(decided),
                    ..
                }),
            ) => {
                let told = across.decide(*decided);
                let _told = cluster.live(SECOND).order(told, clocks[&SECOND]);
                running = None;
            }
            _ => {}
        }
    }
    cluster
}

/// The last moment every shard closed.
fn closed(cluster: &Cluster) -> u64 {
    let states = cluster.shards.values();
    let closed = states.map(|live| {
        let closed = |state: &ShardStateOn<AnyMedium>| state.kv().closed().nanos();
        live.machine.read(closed)
    });
    closed.min().unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn every_shard_is_rewound_to_what_a_read_as_of_the_moment_sees(
        steps in proptest::collection::vec(step(), 0..50),
    ) {
        let mut cluster = ran(&steps);
        let last = cluster.shards.keys().map(|&shard| cluster.now(shard)).max().unwrap();
        cluster.close();
        for to in 0..=closed(&cluster).min(last + 1) {
            let restored = cluster.rewound(to).finish().unwrap();
            prop_assert_eq!(values(&restored), cluster.as_of(to), "to {}", to);
        }
    }

    /// A rewind past every entry is the state the replica holds.
    #[test]
    fn a_rewind_past_every_entry_is_the_state_a_replica_holds(
        steps in proptest::collection::vec(step(), 0..50),
    ) {
        let mut cluster = ran(&steps);
        let held: Vec<_> = cluster
            .shards
            .values()
            .map(|live| (live.machine.read(|state| state.to_memory().unwrap()), live.last() + 1))
            .collect();
        cluster.close();
        let mut expected = Backup::new(held);
        expected.settle();
        prop_assert_eq!(cluster.rewound(FAR - 1).finish().unwrap(), expected);
    }
}
