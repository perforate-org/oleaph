//! Scenarios, and random runs of a cluster against the properties of
//! `specs/raft/raft.qnt`.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use super::{Config, Core, Event, Hard, Patience, Standing, Time, Write};
use crate::log::{Entry, Payload};
use crate::message::{Answer, Append, Message};
use crate::position::{Index, Position, Term};

const HEARTBEAT: u64 = 50;

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

fn config(me: u64, voters: u64, seed: u64) -> Config {
    Config::new(
        node(me),
        (1..=voters).map(node).collect(),
        Patience::new(150, 300),
        HEARTBEAT,
        seed,
    )
}

/// A deterministic draw, so that a failing seed fails the same way again.
struct Draws(u64);

impl Draws {
    fn next(&mut self) -> u64 {
        self.0 = super::xorshift(self.0.max(1));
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
/// not yet synced.
struct Replica {
    core: Core,
    config: Config,
    hard: Hard,
    disk: Vec<Entry>,
    unsynced: Vec<Write>,
    applied: Index,
}

impl Replica {
    fn new(config: Config) -> Self {
        Self {
            core: Core::new(config.clone()),
            config,
            hard: Hard::default(),
            disk: Vec::new(),
            unsynced: Vec::new(),
            applied: Index::ZERO,
        }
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
}

impl Cluster {
    fn new(voters: u64, seed: u64) -> Self {
        let replicas = (1..=voters)
            .map(|id| {
                (
                    node(id),
                    Replica::new(config(id, voters, seed.wrapping_add(id))),
                )
            })
            .collect();
        Self {
            replicas,
            flight: Vec::new(),
            now: Time::default(),
            leaders: BTreeSet::new(),
            committed: BTreeMap::new(),
            proposed: 0,
        }
    }

    /// Carries out `step` of `id` as a driver does: the term and vote
    /// first, then the writes, kept until a sync, then the messages, then
    /// the commit.
    fn carry(&mut self, id: NodeId, step: super::Step) {
        let (hard, writes, sends, commit) = step.into_parts();
        let replica = self.replicas.get_mut(&id).unwrap();
        if let Some(hard) = hard {
            replica.hard = hard;
        }
        replica.unsynced.extend(writes);
        for outgoing in sends {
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
        self.check_leaders();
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
                0 => {
                    let _new = voters.insert(id);
                }
                1 => {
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
    fn join(&mut self, id: NodeId, voters: u64, seed: u64) {
        let _new = self
            .replicas
            .insert(id, Replica::new(config(id.get(), voters, seed)));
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
                Payload::Blank | Payload::Command(_) => None,
            })
            .unwrap_or_else(|| self.replicas[&node(1)].config.voters.clone())
    }

    fn handle(&mut self, id: NodeId, event: Event) {
        let step = self.replicas.get_mut(&id).unwrap().core.handle(event);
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
        replica.core = Core::recover(replica.config.clone(), replica.hard, replica.disk.clone());
        replica.applied = Index::ZERO;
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
        let command = self.proposed.to_be_bytes().to_vec();
        let (_, step) = self
            .replicas
            .get_mut(&leader)
            .unwrap()
            .core
            .propose([command])
            .unwrap();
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
                core.standing() != Standing::Leader && !core.members().includes(*id),
                "{id} is left out only once no leader sends to it"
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

    /// What `id` takes as committed was committed, and a quorum's disks
    /// hold it.
    fn check_commit(&mut self, id: NodeId) {
        let replica = self.replicas.get_mut(&id).unwrap();
        let commit = replica.core.commit();
        let mut index = replica.applied;
        while index < commit {
            index = index.next().unwrap();
            let entry = replica.core.entry(index).unwrap().clone();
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
                .filter(|(_, other)| {
                    other
                        .disk
                        .get(usize::try_from(at.get().saturating_sub(1)).unwrap())
                        == Some(entry)
                })
                .count();
            assert!(
                holders >= quorum,
                "only {holders} disks hold the entry committed at {at}"
            );
        }
    }

    /// One random step: a message delivered, dropped or duplicated, a
    /// tick, a sync, a proposal, or (if `crashes`) a crash.
    fn step(&mut self, draws: &mut Draws, crashes: Crashes) {
        let ids: Vec<NodeId> = self.replicas.keys().copied().collect();
        let id = ids[draws.below(ids.len())];
        match draws.below(10) {
            0..=3 if !self.flight.is_empty() => {
                let at = draws.below(self.flight.len());
                let (from, to, message) = if draws.chance(5) {
                    self.flight[at].clone()
                } else {
                    self.flight.swap_remove(at)
                };
                if !draws.chance(5) {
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

    /// Runs without crashes or losses until a new proposal commits
    /// everywhere, or fails.
    fn settle(&mut self) {
        let before = self.committed.len();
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
                && members.iter().all(|id| {
                    self.replicas[id].core.commit() > Index::new(u64::try_from(before).unwrap())
                });
            if everywhere && self.committed.len() > before {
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
    let mut cluster = Cluster::new(voters, seed);
    let mut draws = Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..3000 {
        cluster.step(&mut draws, crashes);
    }
    cluster.settle();
}

/// Random runs of three voters and two more replicas, with changes of
/// members now and then.
fn run_with_changes(seed: u64) {
    let mut cluster = Cluster::new(3, seed);
    for id in [4, 5] {
        cluster.join(node(id), 3, seed.wrapping_add(id));
    }
    let mut draws = Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..3000 {
        if draws.chance(3) {
            cluster.reconfigure(&mut draws);
        } else {
            cluster.step(&mut draws, Crashes::Some);
        }
    }
    cluster.settle();
}

#[test]
fn random_runs_with_changes_of_members_keep_the_properties_and_recover() {
    for seed in 0..100 {
        run_with_changes(seed);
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
        Index::new(2),
        "the blank entry and the command"
    );
}

/// Elects n1 in a cluster of three, with every message delivered.
fn elected() -> Cluster {
    let mut cluster = Cluster::new(3, 1);
    cluster.handle(node(1), Event::Tick(Time::from_millis(1000)));
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        cluster.handle(to, Event::Received { from, message });
    }
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        if matches!(message, Message::Vote { .. }) {
            cluster.handle(to, Event::Received { from, message });
        }
    }
    assert_eq!(cluster.leader(), Some(node(1)), "n1 won");
    cluster
}

fn deliver(cluster: &mut Cluster) {
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        cluster.handle(to, Event::Received { from, message });
    }
}

#[test]
fn the_leader_sends_before_its_disk_holds_the_entry() {
    let cluster = elected();
    let appends = cluster
        .flight
        .iter()
        .filter(|(from, _, message)| *from == node(1) && matches!(message, Message::Append(_)))
        .count();
    assert_eq!(appends, 2, "the blank entry left for both followers");
    assert!(
        cluster.replicas[&node(1)].disk.is_empty(),
        "before the leader synced it"
    );
}

#[test]
fn the_leader_commits_with_two_follower_disks_before_its_own() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    cluster.sync(node(3));
    deliver(&mut cluster);
    assert_eq!(
        cluster.replicas[&node(1)].core.commit(),
        Index::new(1),
        "the blank entry"
    );
    assert!(
        cluster.replicas[&node(1)].disk.is_empty(),
        "the leader's disk holds nothing yet"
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
        *from == node(2) && matches!(message, Message::Ack { answer: Answer::Holds(index), .. } if *index == Index::new(1))
    });
    assert!(held, "n2 acknowledges the blank entry once it synced");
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
        Index::new(1),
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
    assert_eq!(replica.hard.vote(), Some(node(1)), "the vote is not");
    assert_eq!(replica.core.term(), Term::new(1), "nor the term");
}

#[test]
fn a_candidate_with_a_shorter_log_gets_no_vote() {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    // n3 never took the blank entry, and stands in term 2.
    cluster.replicas.get_mut(&node(3)).unwrap().core =
        Core::recover(config(3, 3, 3), Hard::new(Term::new(1), None), Vec::new());
    cluster.flight.clear();
    cluster.handle(node(3), Event::Tick(Time::from_millis(5000)));
    let request = cluster
        .flight
        .iter()
        .find(|(_, to, message)| *to == node(2) && matches!(message, Message::RequestVote { .. }))
        .cloned()
        .unwrap();
    cluster.flight.clear();
    cluster.handle(
        node(2),
        Event::Received {
            from: request.0,
            message: request.2,
        },
    );
    let refused = cluster.flight.iter().any(|(_, _, message)| {
        matches!(
            message,
            Message::Vote {
                verdict: crate::message::Verdict::Refused,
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
    cluster.flight.clear();
    // n1's blank entry of term 1 is on every disk, but no one knows it is
    // committed. n2 stands in term 2 and wins.
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    deliver(&mut cluster);
    deliver(&mut cluster);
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
        Index::new(2),
        "its blank entry, and the earlier one with it"
    );
    assert_eq!(
        cluster.replicas[&node(2)]
            .core
            .entry(Index::new(2))
            .map(Entry::payload),
        Some(&Payload::Blank),
        "the entry of term 2"
    );
}

#[test]
fn a_step_reports_only_what_changed() {
    let mut core = Core::new(config(1, 1, 7));
    let elect = core.handle(Event::Tick(Time::from_millis(1000)));
    assert_eq!(
        elect.hard(),
        Some(Hard::new(Term::new(1), Some(node(1)))),
        "a lone voter votes for itself in term 1"
    );
    assert_eq!(core.leader(), Some(node(1)), "and leads");
    assert_eq!(
        core.last(),
        Position::new(Index::new(1), Term::new(1)),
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
        Some(Index::new(1)),
        "the blank entry commits"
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
fn the_deadline_fires_once_reached() {
    let mut core = Core::new(config(1, 3, 7));
    let deadline = core.deadline;
    let step = core.handle(Event::Tick(deadline));
    assert_eq!(core.standing(), Standing::Candidate, "it stands at once");
    assert_eq!(step.sends().len(), 2, "and asks both others");
}

#[test]
fn draws_are_xorshift64() {
    assert_eq!(
        super::xorshift(1),
        1_082_269_761,
        "Marsaglia's first draw from 1"
    );
    assert_eq!(
        super::xorshift(1_082_269_761),
        1_152_992_998_833_853_505,
        "and the second, whose shifted bits overlap"
    );
}

#[test]
fn waits_are_spread() {
    let mut core = Core::new(config(1, 3, 7));
    let mut waits = BTreeSet::new();
    for _ in 0..12 {
        let deadline = core.deadline;
        let _step = core.handle(Event::Tick(deadline));
        let _new = waits.insert(core.deadline.0.saturating_sub(deadline.0));
    }
    assert!(
        waits.len() >= 8,
        "a candidate draws again each time: {waits:?}"
    );
}

#[test]
fn echoes_are_ignored_and_strangers_heard() {
    let mut core = Core::new(config(1, 3, 7));
    let request = Message::RequestVote {
        term: Term::new(5),
        last: Position::ORIGIN,
    };
    let echo = core.handle(Event::Received {
        from: node(1),
        message: request.clone(),
    });
    assert!(echo.sends().is_empty(), "no answer to itself");
    assert_eq!(core.term(), Term::ZERO, "its own term counts for nothing");
    // A replica that joins hears from its leader before its log names
    // it; the transport, not the core, keeps strangers out.
    let step = core.handle(Event::Received {
        from: node(9),
        message: request,
    });
    assert_eq!(step.sends().len(), 1, "n9 is answered");
    assert_eq!(core.term(), Term::new(5), "and its term heard");
}

#[test]
fn a_refused_vote_of_a_later_term_keeps_the_followers_wait() {
    let mut cluster = elected();
    deliver(&mut cluster);
    let deadline = cluster.replicas[&node(2)].core.deadline;
    cluster.handle(
        node(2),
        Event::Received {
            from: node(3),
            message: Message::RequestVote {
                term: Term::new(2),
                last: Position::ORIGIN,
            },
        },
    );
    let core = &cluster.replicas[&node(2)].core;
    assert_eq!(core.term(), Term::new(2), "it takes the later term");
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
}

#[test]
fn a_change_of_voters_takes_a_newcomer_in_and_the_leader_out() {
    let mut cluster = Cluster::new(3, 11);
    cluster.join(node(4), 3, 99);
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
    let mut cluster = Cluster::new(3, 11);
    cluster.join(node(4), 3, 99);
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
    let mut core = Core::new(config(2, 3, 7));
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
