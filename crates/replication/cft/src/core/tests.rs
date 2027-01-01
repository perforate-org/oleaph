//! Scenarios, and random runs of a cluster against the properties of
//! `specs/raft/raft.qnt`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use oleaph_consensus::NodeId;

use super::config::Flow;
use super::{
    Ballot, CompactError, Config, Core, Event, Hard, Keeping, NotLeader, Patience, ReadError,
    Recall, Request, Snapshot, Standing, Time, Write, WriteId,
};
use crate::log::{Base, Entry, Payload, Testimony};
use crate::members::Members;
use crate::message::{Answer, Append, Ask, Disk, Message, Plea, Verdict, Voice};
use crate::position::{Incarnation, Index, Position, Term};

mod electing;
mod fast;
mod handover;
mod leaving;
mod losing;
mod lost;
mod pieces;
mod sprout;

const HEARTBEAT: u64 = 50;

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

fn config(me: u64, seed: u64) -> Config {
    Config::new(node(me), Patience::new(150, 300), HEARTBEAT, seed)
}

/// The voters `1..=voters`.
fn group(voters: u64) -> BTreeSet<NodeId> {
    (1..=voters).map(node).collect()
}

/// The entry that founds a shard of the voters `1..=voters`.
fn founding(voters: u64) -> Entry {
    Entry::new(
        Term::ZERO,
        Payload::Change(Members::new(group(voters), BTreeSet::new())),
    )
}

/// Replica `me` with the founding entry of `1..=voters` on its disk, as
/// every voter of a shard holds it once the first leader sent it.
fn founded(me: u64, voters: u64, seed: u64) -> Core {
    Core::recover(
        config(me, seed),
        Hard::new(Term::ZERO, None),
        Base::default(),
        vec![founding(voters)],
    )
}

/// A deterministic draw, so that a failing seed fails the same way again.
struct Draws(u64);

impl Draws {
    fn next(&mut self) -> u64 {
        self.0 = super::config::xorshift(self.0.max(1));
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(
            self.next()
                .checked_rem(u64::try_from(n).unwrap())
                .unwrap_or(0),
        )
        .unwrap()
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next().checked_rem(100).unwrap_or(0) < percent
    }
}

/// One replica with its disk: what a sync made durable, and the writes
/// not yet synced. The disk keeps the entries a snapshot holds, so that
/// the checks can read them.
struct Replica {
    core: Core,
    config: Config,
    hard: Hard,
    base: Base,
    disk: Vec<Entry>,
    unsynced: Vec<Write>,
    applied: Index,
    /// Its records as a witness on its disk, each written before the
    /// witness answers.
    testimony: Vec<Testimony>,
}

impl Replica {
    fn new(config: Config) -> Self {
        Self {
            core: Core::new(config.clone()),
            config,
            hard: Hard::default(),
            base: Base::default(),
            disk: Vec::new(),
            unsynced: Vec::new(),
            applied: Index::ZERO,
            testimony: Vec::new(),
        }
    }

    /// Starts it again, whole, in term 0, with what its disk holds.
    fn whole(&mut self) {
        self.hard = Hard::new(Term::ZERO, None);
        self.core = Core::recover(
            self.config.clone(),
            self.hard,
            Base::default(),
            self.disk.clone(),
        );
    }
}

/// A cluster on a network that delays, reorders, drops and duplicates.
struct Cluster {
    replicas: BTreeMap<NodeId, Replica>,
    flight: Vec<(NodeId, NodeId, Message)>,
    now: Time,
    /// Every (term, leader) seen.
    leaders: BTreeSet<(Term, NodeId)>,
    /// The entry committed at each index.
    committed: BTreeMap<Index, Entry>,
    proposed: u64,
    /// Whether its random steps include handovers.
    handovers: Handovers,
    memory: Memory,
    /// Those whose disk lost something at some time.
    lost: BTreeSet<NodeId>,
    /// The entries that were committed from memory, and that no voter holds
    /// any more.
    forgone: Vec<(Index, Entry)>,
    /// Who asked every voter to revive the shard, and in which term.
    revivals: BTreeSet<(Term, NodeId)>,
}

/// What a cluster's replicas keep in memory of the entries they applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Memory {
    /// All since their snapshots.
    Whole,
    /// No more than they must ([`Core::shed`]).
    Lean,
}

impl Memory {
    /// One for each half of the seeds.
    const fn of(seed: u64) -> Self {
        if seed.is_multiple_of(2) {
            Self::Lean
        } else {
            Self::Whole
        }
    }
}

/// Whether a cluster's random steps include handovers: runs without them
/// keep the draws they had before there were any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handovers {
    Off,
    On,
}

impl Cluster {
    fn new(voters: u64, seed: u64) -> Self {
        let replicas = (1..=voters)
            .map(|id| (node(id), Replica::new(config(id, seed.wrapping_add(id)))))
            .collect();
        let mut cluster = Self {
            replicas,
            flight: Vec::new(),
            now: Time::default(),
            leaders: BTreeSet::new(),
            committed: BTreeMap::new(),
            proposed: 0,
            handovers: Handovers::Off,
            memory: Memory::Whole,
            lost: BTreeSet::new(),
            forgone: Vec::new(),
            revivals: BTreeSet::new(),
        };
        // n1 founds the shard, on its disk before it goes on (a founder
        // that crashes before founds nothing); the others take it from the
        // first leader.
        let founder = cluster.replicas.get_mut(&node(1)).unwrap();
        let step = founder.core.found(group(voters)).unwrap();
        cluster.carry(node(1), step);
        cluster.sync(node(1));
        cluster
    }

    /// Has the leaders of half of the seeds send a few entries at a time, and
    /// have few such appends under way.
    fn flow(&mut self, seed: u64) {
        if seed.is_multiple_of(4) || seed.is_multiple_of(3) {
            for replica in self.replicas.values_mut() {
                let config = replica.config.clone().flowing(Flow::new(50, 2 << 10));
                replica.config = config.clone();
                replica.core.config = config;
            }
        }
    }

    /// A cluster as [`Cluster::new`] makes it, past what is particular to
    /// one that is founded: every replica is whole, as after it voted for
    /// the founder.
    fn begun(voters: u64, seed: u64) -> Self {
        let mut cluster = Self::new(voters, seed);
        for replica in cluster.replicas.values_mut() {
            replica.whole();
        }
        cluster
    }

    /// Carries out `step` of `id` as a driver does: the term and vote
    /// first, then the writes, kept until a sync, then the messages, then
    /// the commit.
    fn carry(&mut self, id: NodeId, step: super::Step) {
        let (hard, snapshot, accepted, writes, sends, commit) = step.into_parts();
        let replica = self.replicas.get_mut(&id).unwrap();
        if let Some(hard) = hard {
            replica.hard = hard;
        }
        if snapshot.is_some() {
            // The restart record holds the records it keeps.
            replica.testimony = replica.core.testimony();
        }
        // The leader's records of the writes it appended, which the
        // writer counts once they are durable: kept at once here.
        replica.testimony.extend(accepted);
        match snapshot {
            Some(Snapshot::Taken { base, .. }) => replica.base = base,
            Some(Snapshot::Received(base)) => {
                // The writes before it reach the disk first, and then the
                // leader's snapshot takes the place of the whole log.
                for write in replica.unsynced.drain(..) {
                    replica
                        .disk
                        .truncate(usize::try_from(write.keep().get()).unwrap());
                    replica.disk.extend_from_slice(write.entries());
                }
                let upto = base.last().index();
                replica.disk = self
                    .committed
                    .range(..=upto)
                    .map(|(_, entry)| entry.clone())
                    .collect();
                replica.applied = upto;
                replica.base = base;
            }
            Some(Snapshot::Dropped) => {
                replica.unsynced.clear();
                replica.disk.clear();
                replica.applied = Index::ZERO;
                replica.base = Base::default();
            }
            _ => {}
        }
        replica.unsynced.extend(writes);
        for outgoing in sends {
            if let Message::RequestVote(ask) = outgoing.message()
                && matches!(ask.plea(), Plea::Revive(_))
            {
                let _new = self.revivals.insert((ask.term(), id));
            }
            self.flight
                .push((id, outgoing.to(), outgoing.message().clone()));
        }
        if commit.is_some() {
            self.check_commit(id);
            // A driver goes on with a change of members once a commit
            // lets it.
            let settled = self.replicas.get_mut(&id).unwrap().core.settle();
            self.carry(id, settled);
        }
        if self.memory == Memory::Lean {
            let lean = self.replicas.get_mut(&id).unwrap();
            lean.core.shed(lean.applied);
        }
        self.check_leaders();
        self.check_return(id);
    }

    /// `id` holds no change that brought it back beside what it had before
    /// it was left out: it dropped that.
    fn check_return(&self, id: NodeId) {
        let core = &self.replicas[&id].core;
        assert_eq!(core.returned(), None, "{id} goes on with its old log");
    }

    /// Has the leader, if any, start a change to random voters and
    /// learners, which it may decline.
    fn reconfigure(&mut self, draws: &mut Draws) {
        let Some(leader) = self.leader() else {
            return;
        };
        let ids: Vec<NodeId> = self.replicas.keys().copied().collect();
        let mut voters = BTreeSet::new();
        let mut learners = BTreeSet::new();
        for id in ids {
            match draws.below(3) {
                // An empty replica does not vote before it caught up.
                0 if self.replicas[&id].core.recall() != Recall::Empty => {
                    let _new = voters.insert(id);
                }
                0 | 1 => {
                    let _new = learners.insert(id);
                }
                _ => {}
            }
        }
        let core = &mut self.replicas.get_mut(&leader).unwrap().core;
        if let Ok((_, step)) = core.change(voters, learners) {
            self.carry(leader, step);
        }
    }

    /// Starts `id`, which no voter knows yet.
    fn join(&mut self, id: NodeId, seed: u64) {
        let _new = self
            .replicas
            .insert(id, Replica::new(config(id.get(), seed)));
    }

    /// The voters a majority of whom hold what is committed: the new
    /// voters of the last committed change, or those the replicas started
    /// with.
    fn committed_voters(&self) -> BTreeSet<NodeId> {
        self.committed
            .values()
            .rev()
            .find_map(|entry| match entry.payload() {
                Payload::Change(members) => Some(members.new_voters().clone()),
                Payload::Blank
                | Payload::Command(_)
                | Payload::Firm(_)
                | Payload::Fast(_)
                | Payload::Drop(_) => None,
            })
            .unwrap_or_default()
    }

    fn handle(&mut self, id: NodeId, event: Event) {
        let core = &mut self.replicas.get_mut(&id).unwrap().core;
        let led = core.standing() == Standing::Leader;
        let forgot = core.recall() == Recall::Forgetful;
        let step = core.handle(event);
        let leads = !led && core.standing() == Standing::Leader;
        if leads && (forgot || self.revivals.contains(&(core.term(), id))) {
            // Those who held what was committed forgot it, and the shard
            // revived under the voter most up to date: what it does not
            // hold, no voter does, and is lost.
            let forgone = self.committed.extract_if(.., |at, entry| {
                core.entry(*at).is_some_and(|held| held != entry) || *at > core.last().index()
            });
            for (at, entry) in forgone {
                assert!(!entry.is_firm(), "{at} was on a quorum's disks");
                self.forgone.push((at, entry));
            }
        }
        self.carry(id, step);
        let ids: Vec<NodeId> = self.replicas.keys().copied().collect();
        for other in ids {
            self.start_over_if_ahead(other);
        }
    }

    /// `id`, if it is a learner that knows as committed what no voter holds
    /// any more, takes nothing more from the leader, and an operator gives it a
    /// new disk.
    fn start_over_if_ahead(&mut self, id: NodeId) {
        let core = &self.replicas[&id].core;
        let ahead = self
            .forgone
            .iter()
            .any(|(at, entry)| *at <= core.commit() && core.entry(*at) == Some(entry));
        if ahead {
            assert!(!self.committed_voters().contains(&id), "{id} votes");
            self.replace_disk(id);
        }
    }

    /// `id` comes back with an empty disk in place of its own.
    fn replace_disk(&mut self, id: NodeId) {
        let _new = self.lost.insert(id);
        let new = Incarnation::new(self.now.as_millis());
        let replica = self.replicas.get_mut(&id).unwrap();
        replica.testimony.clear();
        replica.disk.clear();
        replica.base = Base::default();
        replica.hard = Hard::default().incarnated(new);
        self.crash(id);
    }

    /// `id` keeps its log as `keeping` says from now on.
    fn keep(&mut self, id: NodeId, keeping: Keeping) {
        let step = self.replicas.get_mut(&id).unwrap().core.keep(keeping);
        self.carry(id, step);
    }

    /// Writes `id`'s pending writes to its disk and reports the sync.
    fn sync(&mut self, id: NodeId) {
        let replica = self.replicas.get_mut(&id).unwrap();
        let Some(last) = replica.unsynced.last().map(Write::id) else {
            return;
        };
        for write in replica.unsynced.drain(..) {
            replica
                .disk
                .truncate(usize::try_from(write.keep().get()).unwrap());
            replica.disk.extend_from_slice(write.entries());
        }
        self.handle(id, Event::Synced(last));
    }

    /// `id` stops and comes back with its disk.
    fn crash(&mut self, id: NodeId) {
        let replica = self.replicas.get_mut(&id).unwrap();
        replica.unsynced.clear();
        let base = replica.base.clone();
        let start = base.last().index();
        let tail = replica
            .disk
            .get(start.since(Index::ZERO)..)
            .unwrap_or_default();
        replica.core = Core::recover(replica.config.clone(), replica.hard, base, tail.to_vec());
        replica.core.remember(replica.testimony.clone());
        // The driver writes the new incarnation before anything else.
        replica.hard = replica.core.hard();
        // The machine keeps its snapshot.
        replica.applied = start;
        let now = self.now;
        self.handle(id, Event::Tick(now));
    }

    fn leader(&self) -> Option<NodeId> {
        self.replicas
            .iter()
            .filter(|(_, replica)| replica.core.standing() == Standing::Leader)
            .max_by_key(|(_, replica)| replica.core.term())
            .map(|(id, _)| *id)
    }

    fn propose(&mut self) {
        let Some(leader) = self.leader() else {
            return;
        };
        self.proposed = self.proposed.saturating_add(1);
        let command = self.proposed.to_be_bytes();
        let request = if self.proposed.is_multiple_of(5) {
            Request::Firm(command.into())
        } else {
            Request::Command(command.into())
        };
        // A leader that hands its lead over takes no write.
        let Ok((_, step)) = self
            .replicas
            .get_mut(&leader)
            .unwrap()
            .core
            .submit([request])
        else {
            return;
        };
        self.carry(leader, step);
    }

    fn check_leaders(&mut self) {
        for (id, replica) in &self.replicas {
            if replica.core.standing() == Standing::Leader {
                let _new = self.leaders.insert((replica.core.term(), *id));
            }
        }
        for (id, replica) in &self.replicas {
            let core = &replica.core;
            assert_eq!(
                core.left_out(),
                core.standing() != Standing::Leader && !core.members().left().includes(*id),
                "{id} is left out only once no leader may send to it"
            );
        }
        let terms: BTreeSet<Term> = self.leaders.iter().map(|(term, _)| *term).collect();
        assert_eq!(
            terms.len(),
            self.leaders.len(),
            "two leaders in a term: {:?}",
            self.leaders
        );
    }

    /// What `id` takes as committed was committed, and a quorum holds it:
    /// on disk, or in memory while loose unless it is firm, or forgot or lost it and so stands
    /// for nothing until it holds it again.
    fn check_commit(&mut self, id: NodeId) {
        let replica = self.replicas.get_mut(&id).unwrap();
        let commit = replica.core.commit();
        let mut index = replica.applied;
        while index < commit {
            index = index.next().unwrap();
            let entry = replica.core.entry(index).unwrap().clone();
            if self.forgone.contains(&(index, entry.clone())) {
                // It hears late of what no voter holds any more.
                return;
            }
            let decided = self.committed.entry(index).or_insert_with(|| entry.clone());
            assert_eq!(*decided, entry, "{id} commits another entry at {index}");
        }
        replica.applied = commit;
        let voters = self.committed_voters();
        let quorum = voters.len().div_euclid(2).saturating_add(1);
        for (at, entry) in &self.committed {
            let holders = self
                .replicas
                .iter()
                .filter(|(holder, _)| voters.contains(holder))
                .filter(|(holder, other)| {
                    other
                        .disk
                        .get(usize::try_from(at.get().saturating_sub(1)).unwrap())
                        == Some(entry)
                        || (other.core.keeping() == Keeping::Loose
                            && !entry.is_firm()
                            && other.core.entry(*at) == Some(entry))
                        || other.core.recall() == Recall::Forgetful
                        || (self.lost.contains(holder) && other.core.recall() != Recall::Whole)
                })
                .count();
            assert!(
                holders >= quorum,
                "only {holders} replicas hold the entry committed at {at}"
            );
        }
    }

    /// The leader hands its lead to `to`, if it may.
    fn hand_over(&mut self, to: NodeId) {
        let Some(leader) = self.leader() else {
            return;
        };
        if let Ok(step) = self.replicas.get_mut(&leader).unwrap().core.hand_over(to) {
            self.carry(leader, step);
        }
    }

    /// `id` puts a snapshot in place of the entries it applied, if it
    /// may.
    fn compact(&mut self, id: NodeId) {
        let replica = self.replicas.get_mut(&id).unwrap();
        let upto = replica.applied;
        if let Ok(step) = replica.core.compact(upto) {
            self.carry(id, step);
        }
    }

    /// `id` reads its clock and, if it may answer a read from its own
    /// state, knows every entry any replica takes as committed: no later
    /// leader committed anything while its lease held.
    fn read(&mut self, id: NodeId) {
        let now = self.now;
        self.handle(id, Event::Tick(now));
        let Ok(index) = self.replicas[&id].core.read() else {
            return;
        };
        let known = self
            .replicas
            .values()
            .map(|replica| replica.core.commit())
            .chain(self.committed.keys().next_back().copied())
            .max()
            .unwrap_or(Index::ZERO);
        assert!(
            index >= known,
            "{id} reads at {index}, short of {known}, committed by a later leader"
        );
    }

    /// One random step: a message delivered, dropped or duplicated, a
    /// tick, a sync, a proposal, a snapshot, a log kept loose or synced,
    /// or (if `crashes`) a crash.
    fn step(&mut self, draws: &mut Draws, crashes: Crashes) {
        let ids: Vec<NodeId> = self.replicas.keys().copied().collect();
        let id = ids[draws.below(ids.len())];
        match draws.below(12) {
            0..=3 if !self.flight.is_empty() => {
                let at = draws.below(self.flight.len());
                let (from, to, message) = if draws.chance(5) {
                    self.flight[at].clone()
                } else {
                    self.flight.swap_remove(at)
                };
                if !draws.chance(5) {
                    // A node reads its clock as a message arrives.
                    let now = self.now;
                    self.handle(to, Event::Tick(now));
                    self.handle(to, Event::Received { from, message });
                }
            }
            4 | 5 => {
                self.now = Time::from_millis(
                    self.now
                        .as_millis()
                        .saturating_add(draws.next().checked_rem(40).unwrap_or(0)),
                );
                let now = self.now;
                self.handle(id, Event::Tick(now));
            }
            6 | 7 => self.sync(id),
            8 => self.propose(),
            9 if crashes == Crashes::Some && draws.chance(10) => self.crash(id),
            9 if self.handovers == Handovers::On && draws.chance(10) => self.hand_over(id),
            10 if draws.chance(20) => self.compact(id),
            10 => self.read(id),
            11 if draws.chance(5) => {
                let keeping = if draws.chance(50) {
                    Keeping::Loose
                } else {
                    Keeping::Synced
                };
                self.keep(id, keeping);
            }
            _ => {}
        }
    }

    /// Delivers every message in flight, but those of replicas that the
    /// leader's members leave out: the operator stops them, for one that a
    /// change left out, and that never heard of the change that did, would
    /// stand again and again.
    fn deliver_from_members(&mut self) {
        let heard = self.leader().map(|leader| {
            let mut members = self.replicas[&leader].core.members().everyone();
            let _leads = members.insert(leader);
            members
        });
        for (from, to, message) in std::mem::take(&mut self.flight) {
            if heard.as_ref().is_none_or(|heard| heard.contains(&from)) {
                self.handle(to, Event::Received { from, message });
            }
        }
    }

    /// Runs without crashes or losses until a new proposal, after all that
    /// any log holds, commits everywhere, or fails.
    fn settle(&mut self) {
        let logs = self.replicas.values().map(|held| held.core.last().index());
        let before = logs.max().unwrap_or(Index::ZERO);
        for round in 0_u32..2000 {
            self.now = Time::from_millis(self.now.as_millis().saturating_add(10));
            let now = self.now;
            let ids: Vec<NodeId> = self.replicas.keys().copied().collect();
            for id in &ids {
                self.handle(*id, Event::Tick(now));
                self.sync(*id);
            }
            self.deliver_from_members();
            if round.checked_rem(20) == Some(0) {
                self.propose();
            }
            // Everywhere among the leader's members: a replica a change
            // left out may never hear of it.
            let members = self
                .leader()
                .map(|leader| self.replicas[&leader].core.members().everyone())
                .unwrap_or_default();
            let everywhere = !members.is_empty()
                && members
                    .iter()
                    .all(|id| self.replicas[id].core.commit() > before);
            if everywhere {
                return;
            }
        }
        panic!("nothing more was committed everywhere once the network healed");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Crashes {
    None,
    Some,
}

fn run(voters: u64, seed: u64, crashes: Crashes) {
    run_handing(voters, seed, (crashes, Handovers::Off));
}

fn run_handing(voters: u64, seed: u64, (crashes, handovers): (Crashes, Handovers)) {
    let mut cluster = Cluster::new(voters, seed);
    cluster.handovers = handovers;
    cluster.memory = Memory::of(seed);
    cluster.flow(seed);
    let mut draws = Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..3000 {
        cluster.step(&mut draws, crashes);
    }
    cluster.settle();
}

#[test]
fn random_runs_with_handovers_keep_the_properties_and_recover() {
    for seed in 0..150 {
        run_handing(3, seed, (Crashes::Some, Handovers::On));
        run_handing(5, seed, (Crashes::Some, Handovers::On));
    }
}

#[test]
fn random_runs_of_three_keep_the_properties_and_recover() {
    for seed in 0..150 {
        run(3, seed, Crashes::Some);
    }
}

#[test]
fn random_runs_of_five_keep_the_properties_and_recover() {
    for seed in 0..60 {
        run(5, seed, Crashes::Some);
    }
}

#[test]
fn random_runs_without_crashes_commit() {
    for seed in 0..30 {
        run(3, seed, Crashes::None);
    }
}

#[test]
fn one_voter_leads_and_commits_once_its_disk_holds_the_entry() {
    let mut cluster = Cluster::new(1, 7);
    cluster.handle(node(1), Event::Tick(Time::from_millis(1000)));
    assert_eq!(
        cluster.leader(),
        Some(node(1)),
        "a lone voter elects itself"
    );
    cluster.propose();
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::ZERO,
        "nothing is on disk yet"
    );
    cluster.sync(node(1));
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(3),
        "the founding entry, the blank entry and the command"
    );
}

/// Elects n1 in a cluster of three: every replica stops waiting, and
/// only n1's requests and the answers to them are delivered.
fn elected() -> Cluster {
    let mut cluster = Cluster::begun(3, 1);
    for id in 1..=3 {
        cluster.handle(node(id), Event::Tick(Time::from_millis(1000)));
    }
    // The pre-votes, their answers, the requests for votes.
    for _ in 0..3 {
        for (from, to, message) in std::mem::take(&mut cluster.flight) {
            let answer = matches!(message, Message::PreVoted { .. } | Message::Vote { .. });
            if from == node(1) || (to == node(1) && answer) {
                cluster.handle(to, Event::Received { from, message });
            }
        }
    }
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        if matches!(message, Message::Vote { .. }) {
            cluster.handle(to, Event::Received { from, message });
        }
    }
    assert_eq!(cluster.leader(), Some(node(1)), "n1 won");
    // n1 sends from its last entry, which n2 and n3, which hold nothing,
    // lack: once they say so, it sends them its whole log.
    deliver(&mut cluster);
    deliver(&mut cluster);
    assert!(
        cluster.flight.iter().all(|(_, _, message)| matches!(
            message,
            Message::Append(append) if append.prev() == Position::ORIGIN
        )),
        "n1 sends the founding entry and its blank one: {:?}",
        cluster.flight
    );
    cluster
}

fn deliver(cluster: &mut Cluster) {
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        cluster.handle(to, Event::Received { from, message });
    }
}

/// n1 elected at 1000 and its blank entry committed, with every stamp
/// echoed at 1000.
fn committed_at_1000() -> Cluster {
    let mut cluster = elected();
    deliver(&mut cluster);
    for id in 1..=3 {
        cluster.sync(node(id));
    }
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(2),
        "the founding entry and the blank one"
    );
    cluster
}

#[test]
fn a_leader_reads_while_a_quorum_waits_for_it() {
    let mut cluster = elected();
    let read = |seen: &Cluster, id| seen.replicas[&node(id)].core.read();
    assert_eq!(
        read(&cluster, 1),
        Err(ReadError::Unsure),
        "nothing of its term is committed"
    );
    assert_eq!(
        read(&cluster, 3),
        Err(ReadError::NotLeader(NotLeader::Follows(node(1)))),
        "n3 heard from n1"
    );
    cluster = committed_at_1000();
    assert_eq!(
        read(&cluster, 2),
        Err(ReadError::NotLeader(NotLeader::Follows(node(1)))),
        "n2 follows n1"
    );
    // The lease: the least patience, less a heartbeat and an eighth (18,
    // rounded down).
    let lease = 150 - HEARTBEAT - 18;
    cluster.flight.clear();
    cluster.handle(node(1), Event::Tick(Time::from_millis(1000 + lease - 1)));
    assert_eq!(read(&cluster, 1), Ok(Index::new(2)), "within the lease");
    cluster.handle(node(1), Event::Tick(Time::from_millis(1000 + lease)));
    assert_eq!(read(&cluster, 1), Err(ReadError::Unsure), "past it");
    let waits = [2, 3].map(|id| cluster.replicas[&node(id)].core.deadline);
    assert!(
        waits
            .iter()
            .all(|wait| *wait > Time::from_millis(1000 + lease)),
        "before either follower may vote for another: {waits:?}"
    );
    // A heartbeat's answers renew it.
    deliver(&mut cluster);
    deliver(&mut cluster);
    assert_eq!(read(&cluster, 1), Ok(Index::new(2)), "renewed");
}

#[test]
fn a_leader_no_quorum_hears_from_steps_down() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    // The longest patience after the last stamp a quorum echoed.
    cluster.handle(node(1), Event::Tick(Time::from_millis(1299)));
    assert_eq!(
        cluster.replicas[&node(1)].core.standing(),
        Standing::Leader,
        "a follower may still wait for it"
    );
    cluster.flight.clear();
    // It looks at its next heartbeat.
    let heartbeat = cluster.replicas[&node(1)].core.deadline;
    assert!(heartbeat >= Time::from_millis(1300), "{heartbeat:?}");
    cluster.handle(node(1), Event::Tick(heartbeat));
    let core = &cluster.replicas[&node(1)].core;
    assert_eq!(core.standing(), Standing::Follower, "none need to");
    assert_eq!(core.leader(), None, "and it knows no leader");
}

//= docs/architecture.md#consensus
//# The leader sends an entry while its own disk still writes it, and commits
//# once a majority of the disks hold it.
#[test]
fn the_leader_sends_before_its_disk_holds_the_entry() {
    let cluster = elected();
    let appends = cluster
        .flight
        .iter()
        .filter(|(from, _, message)| *from == node(1) && matches!(message, Message::Append(_)))
        .count();
    assert_eq!(appends, 2, "the blank entry left for both followers");
    assert_eq!(
        cluster.replicas[&node(1)].disk,
        [founding(3)],
        "before the leader synced it"
    );
}

//= docs/architecture.md#consensus
//# The leader sends an entry while its own disk still writes it, and commits
//# once a majority of the disks hold it.
#[test]
fn the_leader_commits_with_two_follower_disks_before_its_own() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    cluster.sync(node(3));
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(2),
        "the founding entry and the blank one"
    );
    assert_eq!(
        cluster.replicas[&node(1)].disk,
        [founding(3)],
        "the leader's disk holds only the founding entry yet"
    );
}

#[test]
fn a_follower_acknowledges_only_what_its_disk_holds() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let early: Vec<_> = cluster
        .flight
        .iter()
        .filter(|(_, _, message)| matches!(message, Message::Ack { answer: Answer::Holds(index), .. } if *index > Index::ZERO))
        .collect();
    assert!(early.is_empty(), "no follower synced: {early:?}");
    cluster.sync(node(2));
    let held = cluster.flight.iter().any(|(from, _, message)| {
        *from == node(2) && matches!(message, Message::Ack { answer: Answer::Holds(index), .. } if *index == Index::new(2))
    });
    assert!(
        held,
        "n2 acknowledges the founding and blank entries once it synced"
    );
}

#[test]
fn the_leaders_memory_is_not_its_disk() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::ZERO,
        "one follower's disk and the leader's memory are not a quorum"
    );
    cluster.sync(node(1));
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(2),
        "with the leader's disk they are"
    );
}

#[test]
fn a_crash_loses_what_the_disk_lacks_and_keeps_the_vote() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.crash(node(2));
    let replica = &cluster.replicas[&node(2)];
    assert_eq!(
        replica.core.last().index(),
        Index::ZERO,
        "the unsynced blank entry is gone"
    );
    assert_eq!(
        replica.hard.vote().map(Ballot::candidate),
        Some(node(1)),
        "the vote is not"
    );
    assert_eq!(replica.core.term(), Term::new(1), "nor the term");
}

#[test]
fn a_candidate_with_a_shorter_log_gets_no_vote() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    // n3 never took the blank entry, and stands in term 2.
    cluster.replicas.get_mut(&node(3)).unwrap().core = Core::recover(
        config(3, 3),
        Hard::new(Term::new(1), None),
        Base::default(),
        vec![founding(3)],
    );
    // n2 stops waiting for n1, so that it would vote.
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    cluster.flight.clear();
    cluster.handle(node(3), Event::Tick(Time::from_millis(5000)));
    let (_, _, ask) = cluster
        .flight
        .iter()
        .find(|(_, to, message)| *to == node(2) && matches!(message, Message::PreVote(_)))
        .cloned()
        .unwrap();
    let Message::PreVote(asked) = &ask else {
        panic!("not a pre-vote");
    };
    let last = asked.last();
    cluster.flight.clear();
    for message in [
        ask,
        Message::RequestVote(Ask::new(
            Term::new(2),
            last,
            Plea::Vote,
            Incarnation::new(0),
        )),
    ] {
        cluster.handle(
            node(2),
            Event::Received {
                from: node(3),
                message,
            },
        );
    }
    let refused =
        |want: fn(&Message) -> bool| cluster.flight.iter().any(|(_, _, message)| want(message));
    let refused = refused(|message| {
        matches!(
            message,
            Message::PreVoted {
                verdict: Verdict::Refused,
                ..
            }
        )
    }) && refused(|message| {
        matches!(
            message,
            Message::Vote {
                verdict: Verdict::Refused,
                ..
            }
        )
    });
    assert!(refused, "n2 holds an entry n3 lacks");
}

#[test]
fn a_new_leader_commits_an_earlier_term_only_with_its_own() {
    let mut cluster = elected();
    deliver(&mut cluster);
    for id in [1, 2, 3] {
        cluster.sync(node(id));
    }
    // n3 stops waiting for n1, so that it would vote for n2.
    cluster.handle(node(3), Event::Tick(Time::from_millis(5000)));
    cluster.flight.clear();
    // n1's blank entry of term 1 is on every disk, but no one knows it is
    // committed. n2 stands in term 2 and wins.
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    // Asks, answers, requests, votes.
    for _ in 0..4 {
        deliver(&mut cluster);
    }
    assert_eq!(cluster.leader(), Some(node(2)), "n2 leads term 2");
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(2)].core.commit(),
        Index::ZERO,
        "nothing of term 2 is on a disk"
    );
    for id in [2, 3] {
        cluster.sync(node(id));
    }
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(2)].core.commit(),
        Index::new(3),
        "its blank entry, and the earlier ones with it"
    );
    assert_eq!(
        cluster.replicas[&node(2)]
            .core
            .entry(Index::new(3))
            .map(Entry::payload),
        Some(&Payload::Blank),
        "the entry of term 2"
    );
}

#[test]
fn a_step_reports_only_what_changed() {
    let mut core = founded(1, 1, 7);
    let elect = core.handle(Event::Tick(Time::from_millis(1000)));
    assert_eq!(
        elect.hard(),
        Some(Hard::new(
            Term::new(1),
            Some(Ballot::new(node(1), Incarnation::new(0)))
        )),
        "a lone voter votes for itself in term 1"
    );
    assert_eq!(core.leader(), Some(node(1)), "and leads");
    assert_eq!(
        core.last(),
        Position::new(Index::new(2), Term::new(1)),
        "its blank entry"
    );
    assert!(elect.sends().is_empty(), "it has no one to tell");
    assert_eq!(elect.commit(), None, "its disk holds nothing yet");
    let [blank] = elect.writes() else {
        panic!("one write: {:?}", elect.writes());
    };
    let synced = core.handle(Event::Synced(blank.id()));
    assert_eq!(synced.hard(), None, "the term and vote stand");
    assert_eq!(
        synced.commit(),
        Some(Index::new(2)),
        "the blank entry commits, and the founding one with it"
    );
    let (_, proposed) = core.propose([b"x".to_vec()]).unwrap();
    let [command] = proposed.writes() else {
        panic!("one write: {:?}", proposed.writes());
    };
    assert_eq!(
        command.id().get(),
        blank.id().get().wrapping_add(1),
        "writes are numbered in order"
    );
    let idle = core.handle(Event::Tick(Time::from_millis(1001)));
    assert_eq!(idle.commit(), None, "nothing new is committed");
}

#[test]
fn one_replica_founds_a_shard_once() {
    let mut core = Core::new(config(1, 7));
    assert_eq!(
        core.found(BTreeSet::new()).unwrap_err(),
        super::FoundError::NoVoters,
        "a shard needs a voter"
    );
    let step = core.found(group(3)).unwrap();
    let [write] = step.writes() else {
        panic!("one write: {:?}", step.writes());
    };
    assert_eq!(write.entries(), [founding(3)], "the founding entry");
    assert_eq!(core.members().new_voters(), &group(3), "its voters count");
    assert_eq!(
        core.found(group(3)).unwrap_err(),
        super::FoundError::Founded,
        "once"
    );
    let mut lost = Core::recover(config(1, 7), core.hard(), Base::default(), Vec::new());
    assert!(
        lost.found(group(3)).is_ok(),
        "again, if it stopped before its disk held that"
    );
    let mut follower = Core::new(config(2, 7));
    let _took = follower.handle(Event::Received {
        from: node(1),
        message: Message::Append(Append::new(
            Term::new(1),
            Position::ORIGIN,
            vec![founding(3)],
            Index::ZERO,
        )),
    });
    assert_eq!(
        follower.found(group(3)).unwrap_err(),
        super::FoundError::Founded,
        "nor by a replica that took it from a leader"
    );
}

#[test]
fn a_replica_nobody_founded_stands_for_nothing() {
    let mut core = Core::new(config(1, 7));
    let deadline = core.deadline;
    let step = core.handle(Event::Tick(deadline));
    assert_eq!(core.standing(), Standing::Follower, "it does not ask");
    assert!(step.sends().is_empty(), "nor send anything");
    assert_eq!(core.term(), Term::ZERO, "nor take a term");
}

#[test]
fn the_deadline_fires_once_reached() {
    let mut core = founded(1, 3, 7);
    let deadline = core.deadline;
    let step = core.handle(Event::Tick(deadline));
    assert_eq!(core.standing(), Standing::PreCandidate, "it asks at once");
    assert_eq!(core.term(), Term::ZERO, "in no term of its own");
    assert_eq!(step.sends().len(), 2, "both others");
}

#[test]
fn draws_are_xorshift64() {
    assert_eq!(
        super::config::xorshift(1),
        1_082_269_761,
        "Marsaglia's first draw from 1"
    );
    assert_eq!(
        super::config::xorshift(1_082_269_761),
        1_152_992_998_833_853_505,
        "and the second, whose shifted bits overlap"
    );
}

#[test]
fn waits_are_spread() {
    let mut core = founded(1, 3, 7);
    let mut waits = BTreeSet::new();
    for _ in 0..12 {
        let deadline = core.deadline;
        let _step = core.handle(Event::Tick(deadline));
        let _new = waits.insert(
            core.deadline
                .as_millis()
                .saturating_sub(deadline.as_millis()),
        );
    }
    assert!(
        waits.len() >= 8,
        "a candidate draws again each time: {waits:?}"
    );
}

#[test]
fn echoes_are_ignored_and_strangers_heard() {
    let mut core = founded(1, 3, 7);
    let ask = Message::PreVote(Ask::new(
        Term::new(5),
        Position::ORIGIN,
        Plea::Vote,
        Incarnation::new(0),
    ));
    let refusal = Message::Vote {
        term: Term::new(5),
        verdict: Verdict::Refused,
        testimony: Vec::new(),
        asked: Incarnation::new(0),
    };
    for message in [ask.clone(), refusal.clone()] {
        let echo = core.handle(Event::Received {
            from: node(1),
            message,
        });
        assert!(echo.sends().is_empty(), "no answer to itself");
    }
    assert_eq!(core.term(), Term::ZERO, "its own term counts for nothing");
    // A replica that joins hears from its leader before its log names
    // it; the transport, not the core, keeps strangers out.
    let step = core.handle(Event::Received {
        from: node(9),
        message: ask,
    });
    assert_eq!(step.sends().len(), 1, "n9 is answered");
    let _step = core.handle(Event::Received {
        from: node(9),
        message: refusal,
    });
    assert_eq!(core.term(), Term::new(5), "and its term heard");
}

#[test]
fn a_pre_candidate_takes_the_term_of_a_later_refusal() {
    let mut core = founded(1, 3, 7);
    let deadline = core.deadline;
    let _ask = core.handle(Event::Tick(deadline));
    let _refused = core.handle(Event::Received {
        from: node(2),
        message: Message::PreVoted {
            term: Term::new(4),
            verdict: Verdict::Refused,
            incarnation: Incarnation::new(0),
            asked: Incarnation::new(0),
        },
    });
    assert_eq!(core.term(), Term::new(4), "n2's term");
    assert_eq!(core.standing(), Standing::Follower, "it follows nobody");
    let later = core.deadline;
    let ask = core.handle(Event::Tick(later));
    assert!(
        ask.sends().iter().all(|send| matches!(
            send.message(),
            Message::PreVote(again) if again.term() == Term::new(5)
        )),
        "and asks for term 5 next: {:?}",
        ask.sends()
    );
}

#[test]
fn a_replica_would_vote_only_once_free_and_only_in_a_later_term() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let last = cluster.replicas[&node(2)].core.last();
    let answer = |seen: &mut Cluster, term| {
        seen.flight.clear();
        seen.handle(
            node(2),
            Event::Received {
                from: node(3),
                message: Message::PreVote(Ask::new(
                    Term::new(term),
                    last,
                    Plea::Vote,
                    Incarnation::new(0),
                )),
            },
        );
        seen.flight.iter().find_map(|(_, _, message)| {
            if let Message::PreVoted { verdict, .. } = message {
                Some(*verdict)
            } else {
                None
            }
        })
    };
    let refused = Some(Verdict::Refused);
    assert_eq!(answer(&mut cluster, 2), refused, "n2 waits for n1");
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    assert_eq!(answer(&mut cluster, 1), refused, "n2's own term");
    assert_eq!(
        answer(&mut cluster, 2),
        Some(Verdict::Granted(Disk::Kept)),
        "n2 waits no more"
    );
}

#[test]
fn a_follower_that_waits_reads_no_request_for_votes() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let request = |term| {
        Message::RequestVote(Ask::new(
            Term::new(term),
            Position::ORIGIN,
            Plea::Vote,
            Incarnation::new(0),
        ))
    };
    let deadline = cluster.replicas[&node(2)].core.deadline;
    cluster.flight.clear();
    cluster.handle(
        node(2),
        Event::Received {
            from: node(3),
            message: request(2),
        },
    );
    let core = &cluster.replicas[&node(2)].core;
    assert_eq!(core.term(), Term::new(1), "it does not take the term");
    assert!(cluster.flight.is_empty(), "nor answer");
    assert_eq!(core.deadline, deadline, "nor wait anew");
}

#[test]
fn a_refused_vote_of_a_later_term_keeps_the_followers_wait() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let request = |term| {
        Message::RequestVote(Ask::new(
            Term::new(term),
            Position::ORIGIN,
            Plea::Vote,
            Incarnation::new(0),
        ))
    };
    // n2 stops waiting for n1, then a later term makes it follow nobody.
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    cluster.handle(
        node(2),
        Event::Received {
            from: node(3),
            message: request(2),
        },
    );
    let deadline = cluster.replicas[&node(2)].core.deadline;
    cluster.handle(
        node(2),
        Event::Received {
            from: node(3),
            message: request(3),
        },
    );
    let core = &cluster.replicas[&node(2)].core;
    assert_eq!(core.term(), Term::new(3), "it takes the later term");
    assert_eq!(
        core.deadline, deadline,
        "but a refusal does not reset its wait"
    );
}

#[test]
fn a_follower_acknowledges_growth_once_and_every_heartbeat() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let acks = |seen: &Cluster| {
        seen.flight
            .iter()
            .filter(|(from, _, message)| *from == node(2) && matches!(message, Message::Ack { .. }))
            .count()
    };
    assert_eq!(acks(&cluster), 0, "nothing new on n2's disk");
    cluster.sync(node(2));
    assert_eq!(acks(&cluster), 1, "the blank entry, once synced");
    cluster.flight.clear();
    let deadline = cluster.replicas[&node(1)].core.deadline;
    cluster.handle(node(1), Event::Tick(deadline));
    deliver(&mut cluster);
    assert_eq!(acks(&cluster), 1, "a heartbeat gets an answer");
    let next = cluster.replicas[&node(1)].core.deadline;
    assert_eq!(next, deadline.after(HEARTBEAT), "the next one");
}

#[test]
fn a_change_of_voters_takes_a_newcomer_in_and_the_leader_out() {
    let mut cluster = Cluster::begun(3, 11);
    cluster.join(node(4), 99);
    cluster.settle();
    let leader = cluster.leader().unwrap();
    let voters: BTreeSet<NodeId> = (1..=4).map(node).filter(|id| *id != leader).collect();
    let (_, step) = cluster
        .replicas
        .get_mut(&leader)
        .unwrap()
        .core
        .change(voters.clone(), BTreeSet::new())
        .unwrap();
    cluster.carry(leader, step);
    // The joint entry commits, then the new voters' entry, then another
    // leader's entry.
    for _ in 0..3 {
        cluster.settle();
    }
    let now = cluster.leader().unwrap();
    assert_ne!(now, leader, "another voter leads");
    assert_eq!(cluster.committed_voters(), voters, "the change committed");
    let former = &cluster.replicas[&leader].core;
    assert_eq!(
        former.standing(),
        Standing::Follower,
        "the former leader stepped down"
    );
}

#[test]
fn a_change_reaches_a_newcomer_at_once() {
    let mut cluster = Cluster::begun(3, 11);
    cluster.join(node(4), 99);
    cluster.settle();
    let leader = cluster.leader().unwrap();
    let core = &mut cluster.replicas.get_mut(&leader).unwrap().core;
    let (_, step) = core
        .change((1..=3).map(node).collect(), BTreeSet::from([node(4)]))
        .unwrap();
    assert!(
        step.sends().iter().any(|outgoing| outgoing.to() == node(4)),
        "the new learner hears of it with the voters"
    );
}

#[test]
fn a_cut_change_gives_way_to_the_one_before() {
    let mut core = founded(2, 3, 7);
    let start = core.members().clone();
    let learners = start.towards((1..=3).map(node).collect(), BTreeSet::from([node(4)]));
    let joint = learners.towards([1, 2, 4].map(node).into(), BTreeSet::new());
    let one = Term::new(1);
    let entries = vec![
        Entry::new(one, Payload::Blank),
        Entry::new(one, Payload::Change(learners.clone())),
        Entry::new(one, Payload::Change(joint.clone())),
    ];
    let _step = core.handle(Event::Received {
        from: node(1),
        message: Message::Append(Append::new(one, Position::ORIGIN, entries, Index::ZERO)),
    });
    assert_eq!(core.members(), &joint, "the last change counts at once");
    let two = Term::new(2);
    let _cut = core.handle(Event::Received {
        from: node(3),
        message: Message::Append(Append::new(
            two,
            Position::new(Index::new(2), one),
            vec![Entry::new(two, Payload::Blank)],
            Index::ZERO,
        )),
    });
    assert_eq!(
        core.members(),
        &learners,
        "the change before it counts again"
    );
}

/// Delivers what is in flight to every replica but n3.
fn deliver_but_to_n3(cluster: &mut Cluster) {
    cluster.flight.retain(|(_, to, _)| *to != node(3));
    deliver(cluster);
}

/// n1 commits its blank entry and a command with n2, and n3 hears
/// nothing.
fn committed_without_n3() -> Cluster {
    let mut cluster = elected();
    for _ in 0..2 {
        deliver_but_to_n3(&mut cluster);
        cluster.sync(node(1));
        cluster.sync(node(2));
        deliver_but_to_n3(&mut cluster);
        if cluster.replicas[&node(1)].core.commit() == Index::new(2) {
            cluster.propose();
        }
    }
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(3),
        "the founding entry, the blank entry and the command"
    );
    cluster
}

/// n1 puts a snapshot in place of what it committed.
fn compacted() -> Cluster {
    let mut cluster = committed_without_n3();
    let step = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .compact(Index::new(3))
        .unwrap();
    assert!(
        matches!(step.snapshot(), Some(Snapshot::Taken { base, tail }) if base.last().index() == Index::new(3) && tail.is_empty()),
        "the driver keeps its image"
    );
    cluster.carry(node(1), step);
    cluster
}

#[test]
fn a_replica_compacts_only_what_it_committed_and_its_disk_holds() {
    let mut cluster = committed_without_n3();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    assert_eq!(
        core.compact(Index::new(4)).unwrap_err(),
        CompactError::Uncommitted,
        "past the commit"
    );
    let step = core.compact(Index::new(2)).unwrap();
    assert_eq!(
        step.snapshot()
            .cloned()
            .map(|snapshot| snapshot.into_parts().1.len()),
        Some(1),
        "the log keeps the command after the blank entry"
    );
    assert_eq!(
        core.compact(Index::new(2)).unwrap_err(),
        CompactError::Held,
        "a snapshot holds it already"
    );
    assert_eq!(core.entry(Index::new(2)), None, "the entry is gone");
    assert!(core.entry(Index::new(3)).is_some(), "the next one is not");
    let mut early = elected();
    deliver(&mut early);
    early.sync(node(2));
    early.sync(node(3));
    deliver(&mut early);
    let leader = &mut early.replicas.get_mut(&node(1)).unwrap().core;
    assert_eq!(leader.commit(), Index::new(2), "committed by the followers");
    assert_eq!(
        leader.compact(Index::new(2)).unwrap_err(),
        CompactError::Undurable,
        "before the leader's own disk holds it"
    );
}

#[test]
fn a_follower_that_lacks_what_the_leader_compacted_takes_its_snapshot() {
    let mut cluster = compacted();
    let heartbeat = cluster.replicas[&node(1)].core.deadline;
    cluster.handle(node(1), Event::Tick(heartbeat));
    for _ in 0..4 {
        deliver(&mut cluster);
    }
    let follower = &cluster.replicas[&node(3)];
    assert_eq!(
        follower.core.base(),
        cluster.replicas[&node(1)].core.base(),
        "n3 holds the leader's snapshot"
    );
    assert_eq!(follower.core.commit(), Index::new(3), "committed");
    assert_eq!(follower.core.durable(), Index::new(3), "and durable");
    assert_eq!(
        follower.base.last().index(),
        Index::new(3),
        "the driver took the leader's state"
    );
    let matched = match &cluster.replicas[&node(1)].core.role {
        super::Role::Leader { peers, .. } => peers.matched(node(3)),
        other @ (super::Role::Follower { .. }
        | super::Role::PreCandidate { .. }
        | super::Role::Candidate { .. }) => {
            panic!("n1 leads: {other:?}")
        }
    };
    assert_eq!(matched, Index::new(3), "the leader learns it");
}

/// The first entry each replica has in memory, once each let go of what
/// it applied, which is what it committed.
fn first_kept(cluster: &mut Cluster) -> [u64; 3] {
    [1, 2, 3].map(|id| {
        let core = &mut cluster.replicas.get_mut(&node(id)).unwrap().core;
        core.shed(core.commit());
        core.base().last().index().get().saturating_add(1)
    })
}

#[test]
fn replicas_let_go_of_what_every_disk_holds() {
    let mut cluster = committed_without_n3();
    assert_eq!(first_kept(&mut cluster), [1; 3], "n3's disk holds nothing");
    let heartbeat = |seen: &mut Cluster| {
        let deadline = seen.replicas[&node(1)].core.deadline;
        seen.handle(node(1), Event::Tick(deadline));
        for _ in 0..4 {
            deliver(seen);
        }
    };
    heartbeat(&mut cluster);
    assert_eq!(first_kept(&mut cluster), [1; 3], "nor what it only took");
    cluster.sync(node(3));
    deliver(&mut cluster);
    assert_eq!(first_kept(&mut cluster), [4, 1, 1], "n1 heard from n3");
    heartbeat(&mut cluster);
    assert_eq!(first_kept(&mut cluster), [4; 3], "and told the others");
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    assert_eq!(core.snapshotted(), Index::ZERO, "its disk keeps them");
    assert_eq!(core.compactable(Index::new(3)), Ok(()), "until a snapshot");
}

#[test]
fn a_replica_keeps_what_its_machine_did_not_apply() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    core.shed(Index::new(1));
    assert_eq!(core.entry(Index::new(1)), None);
    assert!(core.entry(Index::new(2)).is_some());
    core.shed(Index::new(9));
    assert_eq!(core.entry(Index::new(2)), None, "all it committed");
}

#[test]
fn a_replica_that_keeps_its_log_loose_lets_go_of_nothing() {
    let mut cluster = committed_at_1000();
    cluster.keep(node(1), Keeping::Loose);
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    core.shed(Index::new(2));
    assert!(core.entry(Index::new(1)).is_some());
}

#[test]
fn a_late_snapshot_keeps_the_entries_after_it() {
    let mut cluster = compacted();
    cluster.propose();
    deliver_but_to_n3(&mut cluster);
    cluster.sync(node(2));
    let base = cluster.replicas[&node(1)].core.base();
    let term = cluster.replicas[&node(1)].core.term();
    cluster.handle(
        node(2),
        Event::Received {
            from: node(1),
            message: Message::Snapshot { term, base },
        },
    );
    let follower = &cluster.replicas[&node(2)].core;
    assert_eq!(
        follower.last().index(),
        Index::new(4),
        "it keeps the fourth entry"
    );
    assert_eq!(
        follower.base().last().index(),
        Index::ZERO,
        "and its own entries: no snapshot"
    );
    assert_eq!(follower.commit(), Index::new(3), "it learns the commit");
}

/// How much of the three entries n2 takes its disk holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// None of them.
    Nothing,
    /// The first two.
    Two,
}

/// n2 takes three entries from n1 in term 1, as known committed up to
/// `commit`, with its disk holding `held` of them, and then n1's snapshot
/// of the first two. Returns n2 and the snapshot it put in place of its
/// log, if it did.
fn takes_a_snapshot_of_two(commit: u64, held: Held) -> (Core, Option<Snapshot>) {
    let mut core = founded(2, 3, 2);
    let term = Term::new(1);
    let entry = |byte| Entry::new(term, Payload::Command(vec![byte].into()));
    let send = |follower: &mut Core, prev: Position, entries: Vec<Entry>| {
        let append = Append::new(term, prev, entries, Index::new(commit));
        follower.handle(Event::Received {
            from: node(1),
            message: Message::Append(append),
        })
    };
    match held {
        Held::Nothing => {
            let _step = send(
                &mut core,
                Position::ORIGIN,
                vec![entry(1), entry(2), entry(3)],
            );
        }
        Held::Two => {
            let first = send(&mut core, Position::ORIGIN, vec![entry(1), entry(2)]);
            let id = first.writes()[0].id();
            let _synced = core.handle(Event::Synced(id));
            let second = Position::new(Index::new(2), term);
            let _step = send(&mut core, second, vec![entry(3)]);
        }
    }
    let base = Base::new(Position::new(Index::new(2), term), None);
    let step = core.handle(Event::Received {
        from: node(1),
        message: Message::Snapshot { term, base },
    });
    let snapshot = step.snapshot().cloned();
    (core, snapshot)
}

#[test]
fn a_follower_whose_disk_holds_the_snapshots_end_keeps_its_entries() {
    let (core, snapshot) = takes_a_snapshot_of_two(0, Held::Two);
    assert_eq!(snapshot, None, "nothing takes the place of its log");
    assert_eq!(core.last().index(), Index::new(3), "the third stays");
    assert_eq!(core.commit(), Index::new(2), "it learns the commit");
}

#[test]
fn a_follower_whose_disk_lacks_the_snapshots_end_takes_the_snapshot() {
    let (core, snapshot) = takes_a_snapshot_of_two(0, Held::Nothing);
    assert!(
        matches!(snapshot, Some(Snapshot::Received(base)) if base.last().index() == Index::new(2)),
        "its memory held the entries, its disk did not"
    );
    assert_eq!(
        core.last().index(),
        Index::new(2),
        "the snapshot is its log"
    );
    assert_eq!(core.durable(), Index::new(2), "and on its disk");
}

#[test]
fn a_follower_that_knows_the_snapshot_committed_takes_nothing_of_it() {
    let (core, snapshot) = takes_a_snapshot_of_two(2, Held::Nothing);
    assert_eq!(snapshot, None, "it knew as much");
    assert_eq!(core.last().index(), Index::new(3), "its log stays");
}

#[test]
fn a_write_names_the_terms_it_puts_after_what_it_keeps() {
    let blank = |of| Entry::new(Term::new(of), Payload::Blank);
    let write = Write::new(WriteId::first(), Index::new(2), vec![blank(1), blank(3)]);
    let terms: Vec<_> = (1..=5).map(|at| write.term_at(Index::new(at))).collect();
    assert_eq!(
        terms,
        vec![None, None, Some(Term::new(1)), Some(Term::new(3)), None]
    );
}

/// n1 elected, n1 and n2 loose, their disks with the founding entry and the
/// blank one: they commit a command from memory.
fn loose_commit() -> Cluster {
    let mut cluster = elected();
    cluster.keep(node(1), Keeping::Loose);
    cluster.keep(node(2), Keeping::Loose);
    deliver(&mut cluster);
    cluster.sync(node(1));
    cluster.sync(node(2));
    deliver(&mut cluster);
    cluster.propose();
    deliver(&mut cluster);
    deliver(&mut cluster);
    cluster
}

#[test]
fn a_loose_quorum_commits_from_memory() {
    let cluster = loose_commit();
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(3),
        "the founding entry, the blank one and the command"
    );
    assert_eq!(cluster.replicas[&node(1)].disk.len(), 2, "n1 synced two");
    assert_eq!(cluster.replicas[&node(2)].disk.len(), 2, "and so did n2");
}

#[test]
fn a_loose_quorum_commits_a_firm_command_once_its_disks_hold_it() {
    let mut cluster = loose_commit();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (_, step) = core.submit([Request::Firm([1].into())]).unwrap();
    assert!(
        step.writes().iter().any(Write::is_firm),
        "its write waits for no interval"
    );
    cluster.carry(node(1), step);
    cluster.propose();
    deliver(&mut cluster);
    deliver(&mut cluster);
    let commit = |seen: &Cluster| seen.replicas[&node(1)].core.commit();
    assert_eq!(commit(&cluster), Index::new(3), "what comes before it");
    cluster.sync(node(1));
    assert_eq!(commit(&cluster), Index::new(3), "one disk is no quorum");
    cluster.sync(node(2));
    deliver(&mut cluster);
    assert_eq!(commit(&cluster), Index::new(5), "the command after it too");
}

#[test]
fn a_loose_replica_that_crashes_forgets_in_a_new_incarnation() {
    let mut cluster = loose_commit();
    cluster.crash(node(2));
    let hard = cluster.replicas[&node(2)].hard;
    assert_eq!(hard.recall(), Recall::Forgetful, "it may have lost entries");
    assert_eq!(hard.keeping(), Keeping::Loose, "it stays loose");
    assert_eq!(
        hard.incarnation().get(),
        2,
        "a new incarnation, which no leader may have named"
    );
    cluster.crash(node(3));
    let synced = cluster.replicas[&node(3)].hard;
    assert_eq!(
        synced.recall(),
        Recall::Whole,
        "a synced crash forgets nothing"
    );
    assert_eq!(synced.incarnation().get(), 0, "and starts no incarnation");
}

#[test]
fn a_loose_founder_forgets_though_its_disk_does_not_say_that_it_counted() {
    let hard = Hard::new(
        Term::new(1),
        Some(Ballot::new(node(1), Incarnation::new(0))),
    )
    .kept(Keeping::Loose, Recall::Founding);
    let restarted = |entries| Core::recover(config(1, 7), hard, Base::default(), entries).hard();
    let led = restarted(vec![founding(3), Entry::new(Term::new(1), Payload::Blank)]);
    assert_eq!(led.recall(), Recall::Forgetful, "it counted what it led");
    assert_eq!(led.incarnation().get(), 2);
    let before = restarted(vec![founding(3)]);
    assert_eq!(before.recall(), Recall::Founding, "it sent nothing yet");
}

#[test]
fn a_forgetful_replica_votes_only_for_a_revival() {
    let mut cluster = loose_commit();
    cluster.crash(node(2));
    cluster.flight.clear();
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    cluster.flight.clear();
    let ask = |plea| Event::Received {
        from: node(3),
        message: Message::RequestVote(Ask::new(
            Term::new(9),
            Position::new(Index::new(2), Term::new(1)),
            plea,
            Incarnation::new(0),
        )),
    };
    cluster.handle(node(2), ask(Plea::Vote));
    cluster.handle(node(2), ask(Plea::Revive(Some(Incarnation::new(2)))));
    let verdicts: Vec<_> = std::mem::take(&mut cluster.flight)
        .into_iter()
        .filter_map(|(_, _, message)| {
            if let Message::Vote { verdict, .. } = message {
                Some(verdict)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        verdicts,
        [Verdict::Refused, Verdict::Granted(Disk::Kept)],
        "{verdicts:?}"
    );
}

#[test]
fn a_forgetful_replica_says_it_forgot_to_a_pre_candidate() {
    let mut cluster = loose_commit();
    cluster.crash(node(2));
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    cluster.flight.clear();
    let ask = |term| Event::Received {
        from: node(3),
        message: Message::PreVote(Ask::new(
            Term::new(term),
            Position::new(Index::new(2), Term::new(1)),
            Plea::Vote,
            Incarnation::new(0),
        )),
    };
    // The pre-candidate holds all that n2's disk kept.
    cluster.handle(node(2), ask(9));
    // It has seen this term.
    cluster.handle(node(2), ask(1));
    let verdicts: Vec<_> = std::mem::take(&mut cluster.flight)
        .into_iter()
        .filter_map(|(_, _, message)| {
            if let Message::PreVoted { verdict, .. } = message {
                Some(verdict)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        verdicts,
        [Verdict::Forgot(Disk::Kept), Verdict::Refused],
        "{verdicts:?}"
    );
}

#[test]
fn a_forgetful_replica_catches_up_once_the_leader_heard_its_incarnation() {
    let mut cluster = loose_commit();
    cluster.crash(node(2));
    cluster.flight.clear();
    let heartbeat = cluster.replicas[&node(1)].core.deadline;
    cluster.handle(node(1), Event::Tick(heartbeat));
    let to_n2 = |seen: &Cluster| {
        seen.flight
            .iter()
            .filter(|(_, to, _)| *to == node(2))
            .filter_map(|(_, _, message)| {
                if let Message::Append(append) = message {
                    Some(append.incarnation())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        to_n2(&cluster),
        [Some(Incarnation::new(0))],
        "the leader knows n2's first incarnation"
    );
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(2)].core.recall(),
        Recall::Forgetful,
        "an append to an earlier incarnation leaves it forgetful"
    );
    // The leader hears that n2 lacks what it sent.
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(1)].core.matched().get(&node(2)),
        Some(&Index::ZERO),
        "what n2 told before counts for nothing"
    );
    assert_eq!(
        to_n2(&cluster),
        [Some(Incarnation::new(2))],
        "the leader sends its whole log to the new incarnation"
    );
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(2)].core.recall(),
        Recall::Whole,
        "n2 holds all the leader counted it for"
    );
}

#[test]
fn an_acknowledgement_from_an_earlier_incarnation_tells_nothing() {
    let mut cluster = loose_commit();
    cluster.crash(node(2));
    cluster.flight.clear();
    let ack = |index, incarnation| Event::Received {
        from: node(2),
        message: Message::Ack {
            term: Term::new(1),
            answer: Answer::Holds(Index::new(index)),
            stamp: None,
            incarnation: Incarnation::new(incarnation),
            voice: Voice::Counts,
        },
    };
    cluster.handle(node(1), ack(1, 1));
    cluster.handle(node(1), ack(2, 0));
    assert_eq!(
        cluster.replicas[&node(1)].core.matched().get(&node(2)),
        Some(&Index::new(1)),
        "the later incarnation's"
    );
    cluster.handle(node(1), ack(2, 1));
    cluster.handle(node(1), ack(1, 1));
    assert_eq!(
        cluster.replicas[&node(1)].core.matched().get(&node(2)),
        Some(&Index::new(2)),
        "a late answer of the same incarnation takes nothing back"
    );
}

#[test]
fn a_shard_whose_voters_all_forgot_revives_with_every_voter() {
    let mut cluster = loose_commit();
    cluster.keep(node(3), Keeping::Loose);
    cluster.sync(node(1));
    for id in 1..=3 {
        cluster.crash(node(id));
    }
    cluster.flight.clear();
    for id in 1..=3 {
        cluster.handle(node(id), Event::Tick(Time::from_millis(5000)));
    }
    // Two voters are not every voter.
    for _ in 0..6 {
        for (from, to, message) in std::mem::take(&mut cluster.flight) {
            if from != node(3) && to != node(3) {
                cluster.handle(to, Event::Received { from, message });
            }
        }
    }
    assert_eq!(cluster.leader(), None, "no revival without n3");
    for id in 1..=3 {
        cluster.handle(node(id), Event::Tick(Time::from_millis(10_000)));
    }
    for _ in 0..6 {
        deliver(&mut cluster);
    }
    let leader = cluster.leader().expect("a revived leader");
    assert_eq!(leader, node(1), "the one that synced the command");
    assert_eq!(
        cluster.replicas[&leader].core.recall(),
        Recall::Whole,
        "it holds what it leads"
    );
    assert_eq!(
        cluster.committed.get(&Index::new(3)),
        cluster.replicas[&leader].core.entry(Index::new(3)),
        "the command n1 kept"
    );
}

#[test]
fn a_driver_tells_the_time_twice_a_heartbeat() {
    let pulse = |heartbeat| Config::new(node(1), Patience::new(10, 20), heartbeat, 0).pulse();
    assert_eq!(pulse(50), Duration::from_millis(25));
    assert_eq!(pulse(5), Duration::from_millis(3), "rounded up");
    assert_eq!(pulse(0), Duration::from_millis(1), "never without end");
}
