//! Scenarios of the fast path (CURP): witnesses, the leader's append, and
//! what a new leader takes back. `specs/curp/curp.qnt` models them.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use super::{Cluster, Crashes, Draws, Handovers, Memory, committed_at_1000, deliver, losing, node};
use crate::core::{Core, Event, ReadError, Standing, Time, Witnessed, Witnesses};
use crate::log::Payload;
use crate::log::{Fast, FastId, Testimony};
use crate::message::{Answer, Message, Voice};
use crate::position::{Incarnation, Index, Term};

fn write(seq: u64, key: &[u8]) -> Fast {
    Fast::new(FastId::new(9, seq), [key.to_vec()], vec![42])
}

/// What `core` answers of a write it recorded in `term`.
fn recorded(core: &Core, term: Term) -> Witnessed {
    Witnessed::Recorded {
        term,
        incarnation: core.hard().incarnation(),
    }
}

/// The writes on the fast path in `id`'s log, in order.
fn fast_writes(cluster: &Cluster, id: u64) -> Vec<FastId> {
    let core = &cluster.replicas[&node(id)].core;
    (1..=core.last().index().get())
        .filter_map(|at| match core.entry(Index::new(at))?.payload() {
            Payload::Fast(fast) => Some(fast.id()),
            Payload::Blank | Payload::Command(_) | Payload::Change(_) | Payload::Drop(_) => None,
        })
        .collect()
}

/// Delivers and syncs until the leader `leader`, which took the lead at
/// `since`, committed its log, and then sends a heartbeat that tells the
/// followers.
fn replicate(cluster: &mut Cluster, leader: u64, since: Time) {
    for _ in 0..6 {
        deliver(cluster);
        for id in 1..=3 {
            cluster.sync(node(id));
        }
    }
    cluster.handle(node(leader), Event::Tick(since.after(super::HEARTBEAT)));
    deliver(cluster);
}

/// n1 leads; n2 and n3 elect n2 in the next term, hearing nothing from
/// n1, whose messages are lost.
fn n2_takes_over(cluster: &mut Cluster) {
    cluster.flight.clear();
    cluster.handle(node(2), Event::Tick(Time::from_millis(5000)));
    cluster.handle(node(3), Event::Tick(Time::from_millis(5000)));
    for _ in 0..4 {
        cluster.flight.retain(|(from, to, message)| {
            *from != node(1)
                && *to != node(1)
                && !(*from == node(3) && matches!(message, Message::PreVote(_)))
        });
        deliver(cluster);
    }
    assert_eq!(cluster.leader(), Some(node(2)), "n2 won");
}

#[test]
fn a_write_a_superquorum_recorded_survives_its_leader() {
    let mut cluster = committed_at_1000();
    let term = cluster.replicas[&node(1)].core.term();
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .accept(write(1, b"k"))
        .unwrap();
    cluster.carry(node(1), step);
    for id in [2, 3] {
        let core = &mut cluster.replicas.get_mut(&node(id)).unwrap().core;
        assert_eq!(core.witness(write(1, b"k")), recorded(core, term));
    }
    // Three of three recorded it in n1's term: it is done, though no
    // follower's log holds it.
    assert!(fast_writes(&cluster, 2).is_empty());
    n2_takes_over(&mut cluster);
    assert_eq!(fast_writes(&cluster, 2), [FastId::new(9, 1)], "taken back");
    // n2 reads nothing until what it took back commits.
    assert_eq!(
        cluster.replicas[&node(2)].core.read(),
        Err(ReadError::Unsure)
    );
    replicate(&mut cluster, 2, Time::from_millis(5000));
    let leader = &cluster.replicas[&node(2)].core;
    assert!(leader.commit() >= leader.last().index(), "it committed");
    // n1, deposed, took n2's log and forgot its own record with it; n3
    // forgot its record once it committed the write: a write of the
    // same key is recorded again.
    assert_eq!(cluster.replicas[&node(3)].core.commit(), leader.commit());
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    let now = core.term();
    assert_eq!(core.witness(write(2, b"k")), recorded(core, now));
}

#[test]
fn a_write_one_witness_recorded_is_not_taken_back() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    let _recorded = core.witness(write(1, b"k"));
    n2_takes_over(&mut cluster);
    assert!(fast_writes(&cluster, 2).is_empty());
}

#[test]
fn a_record_of_a_write_never_done_goes_once_a_new_leaders_blank_commits() {
    let mut cluster = committed_at_1000();
    // n3 records it just before n2 takes over: too lately to tell the new
    // leader of it, which would drop it.
    cluster.handle(node(3), Event::Tick(Time::from_millis(4900)));
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    let _recorded = core.witness(write(1, b"k"));
    n2_takes_over(&mut cluster);
    let leader = &cluster.replicas[&node(2)].core;
    let blank = leader.last().index();
    assert_eq!(
        leader.entry(blank).map(|entry| entry.payload().clone()),
        Some(Payload::Blank),
        "the blank entry last"
    );
    // n3 still holds the record, which turns down a write of the key.
    let holding = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    assert_eq!(
        holding.witness(write(2, b"k")),
        Witnessed::Clashes(FastId::new(9, 1))
    );
    replicate(&mut cluster, 2, Time::from_millis(5000));
    let swept = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    assert!(swept.commit() >= blank, "the blank committed");
    assert!(swept.testimony().is_empty(), "the record went");
    assert!(!swept.drops(FastId::new(9, 1)), "not dropped: swept");
    let now = swept.term();
    assert_eq!(swept.witness(write(2, b"k")), recorded(swept, now));
}

/// Ticks every replica every heartbeat from `from` to `to`, delivering
/// and syncing in between.
fn run_until(cluster: &mut Cluster, from: u64, to: u64) {
    for millis in (from..=to).step_by(usize::try_from(super::HEARTBEAT).unwrap()) {
        for id in 1..=3 {
            cluster.handle(node(id), Event::Tick(Time::from_millis(millis)));
        }
        for _ in 0..3 {
            deliver(cluster);
            for id in 1..=3 {
                cluster.sync(node(id));
            }
        }
    }
}

#[test]
fn the_leader_drops_a_write_a_witness_held_for_long_that_it_never_heard_of() {
    let mut cluster = committed_at_1000();
    let unheard = FastId::new(9, 1);
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    let _recorded = core.witness(write(1, b"k"));
    run_until(&mut cluster, 1000, 2100);
    let early = &cluster.replicas[&node(1)].core;
    assert!(!early.drops(unheard), "not yet: its writer may be at work");
    assert_eq!(cluster.replicas[&node(3)].core.testimony().len(), 1);
    run_until(&mut cluster, 2150, 2600);
    assert_eq!(cluster.leader(), Some(node(1)), "n1 led all along");
    let leader = &cluster.replicas[&node(1)].core;
    assert!(leader.drops(unheard), "dropped");
    assert!(!leader.drops(FastId::new(9, 2)), "no other");
    let drops = (1..=leader.last().index().get())
        .filter(|at| {
            leader
                .entry(Index::new(*at))
                .map(|entry| entry.payload().clone())
                == Some(Payload::Drop(unheard))
        })
        .count();
    assert_eq!(drops, 1, "once, though n3 may tell of it again");
    let witness = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    assert!(
        witness.commit() >= witness.last().index(),
        "the drop committed"
    );
    assert!(witness.testimony().is_empty(), "the record went");
    let term = witness.term();
    assert_eq!(
        witness.witness(write(2, b"k")),
        recorded(witness, term),
        "the key is free"
    );
}

#[test]
fn the_leader_drops_no_write_its_log_holds() {
    let mut cluster = committed_at_1000();
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .accept(write(1, b"k"))
        .unwrap();
    cluster.carry(node(1), step);
    // n2 holds a record of it, but its log does not hold it yet.
    let core = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    let _recorded = core.witness(write(1, b"k"));
    cluster.flight.clear();
    let term = cluster.replicas[&node(1)].core.term();
    let tell = Message::Unheard {
        term,
        writes: vec![FastId::new(9, 1), FastId::new(9, 2)],
    };
    cluster.flight.push((node(2), node(1), tell));
    deliver(&mut cluster);
    let leader = &cluster.replicas[&node(1)].core;
    assert!(!leader.drops(FastId::new(9, 1)), "its log holds it");
    assert!(leader.drops(FastId::new(9, 2)), "but not the other");
}

#[test]
fn a_leader_hears_of_unheard_writes_only_in_its_term() {
    let mut cluster = committed_at_1000();
    let term = cluster.replicas[&node(1)].core.term();
    cluster.flight.clear();
    let earlier = Message::Unheard {
        term: Term::new(term.get() - 1),
        writes: vec![FastId::new(9, 1)],
    };
    cluster.flight.push((node(2), node(1), earlier));
    let to_follower = Message::Unheard {
        term,
        writes: vec![FastId::new(9, 1)],
    };
    cluster.flight.push((node(3), node(2), to_follower));
    deliver(&mut cluster);
    for id in 1..=2 {
        assert!(
            !cluster.replicas[&node(id)].core.drops(FastId::new(9, 1)),
            "n{id}"
        );
    }
}

#[test]
fn a_new_leader_appends_what_it_took_back_before_its_blank_entry() {
    let mut cluster = committed_at_1000();
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .accept(write(1, b"k"))
        .unwrap();
    cluster.carry(node(1), step);
    for id in [2, 3] {
        let core = &mut cluster.replicas.get_mut(&node(id)).unwrap().core;
        let _recorded = core.witness(write(1, b"k"));
    }
    n2_takes_over(&mut cluster);
    let leader = &cluster.replicas[&node(2)].core;
    let last = leader.last().index();
    let payloads: Vec<Payload> = [last.get() - 1, last.get()]
        .into_iter()
        .filter_map(|at| leader.entry(Index::new(at)))
        .map(|entry| entry.payload().clone())
        .collect();
    assert_eq!(payloads, [Payload::Fast(write(1, b"k")), Payload::Blank]);
    assert_eq!(
        leader.led_from(),
        Some(Index::new(last.get() - 1)),
        "its term starts with what it took back"
    );
}

#[test]
fn a_record_made_after_the_vote_is_in_the_new_term() {
    let mut cluster = committed_at_1000();
    let before = cluster.replicas[&node(1)].core.term();
    n2_takes_over(&mut cluster);
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    let after = core.term();
    assert!(after > before);
    // n1's write, recorded late by a voter of n2's term, does not count
    // for n1's term.
    assert_eq!(core.witness(write(1, b"k")), recorded(core, after));
}

#[test]
fn the_leader_and_learners_witness_nothing() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    assert_eq!(core.standing(), Standing::Leader);
    assert_eq!(core.witness(write(1, b"k")), Witnessed::Leads);
    let mut stranger = Core::new(super::config(4, 4));
    assert_eq!(stranger.witness(write(1, b"k")), Witnessed::Outside);
}

#[test]
fn a_witness_turns_down_a_clash_until_the_first_write_commits() {
    let mut cluster = committed_at_1000();
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .accept(write(1, b"k"))
        .unwrap();
    cluster.carry(node(1), step);
    let core = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    let term = core.term();
    assert_eq!(core.witness(write(1, b"k")), recorded(core, term));
    assert_eq!(
        core.witness(write(2, b"k")),
        Witnessed::Clashes(FastId::new(9, 1))
    );
    replicate(&mut cluster, 1, Time::from_millis(1000));
    let witness = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    assert_eq!(witness.witness(write(2, b"k")), recorded(witness, term));
    assert_eq!(term, Term::new(1));
}

/// The writers of random runs: each write goes to the leader and to every
/// other replica as a witness, which hears it at some step, or never; it
/// is done once the leader answered, as its disk holds it, and enough of the
/// witnesses that the leader names recorded it in that leader's term, or
/// once it committed.
#[derive(Default)]
struct Writers {
    sent: u64,
    /// The writes that no leader answered yet: who appended each, where,
    /// and in which term.
    appended: BTreeMap<FastId, (NodeId, Index, Term)>,
    /// What the leader answered: its term, and whose records count.
    answered: BTreeMap<FastId, (Term, Witnesses)>,
    /// The terms each write was recorded in, by replica and incarnation.
    recorded: BTreeMap<FastId, BTreeMap<(NodeId, Incarnation), Term>>,
    /// Writes on their way to witnesses.
    asks: Vec<(NodeId, Fast)>,
    /// The writes done, in the order they were done.
    done: Vec<FastId>,
    /// How many of them were done before they committed.
    early: usize,
    /// How many writes were done when each was sent.
    after: BTreeMap<FastId, usize>,
}

impl Writers {
    /// Sends a write of one of three keys, if a replica leads.
    fn send(&mut self, cluster: &mut Cluster, draws: &mut Draws) {
        let Some(leader) = cluster.leader() else {
            return;
        };
        self.sent = self.sent.saturating_add(1);
        let key = u8::try_from(draws.below(3)).unwrap();
        let id = FastId::new(1, self.sent);
        let fast = Fast::new(id, [vec![key]], self.sent.to_be_bytes().to_vec());
        let core = &mut cluster.replicas.get_mut(&leader).unwrap().core;
        // A leader that hands its lead over takes no write: none was sent.
        let Ok((proposed, step)) = core.accept(fast.clone()) else {
            return;
        };
        let _sent = self.after.insert(id, self.done.len());
        assert_eq!(
            step.testimony(),
            [Testimony::new(fast.clone(), proposed.term())],
            "the leader's record goes with the entry"
        );
        let at = core.last().index();
        let _first = self.appended.insert(id, (leader, at, proposed.term()));
        cluster.carry(leader, step);
        for other in cluster.replicas.keys().filter(|other| **other != leader) {
            self.asks.push((*other, fast.clone()));
        }
    }

    /// Each leader answers the writers of what its disk holds, if it still
    /// leads and can tell whose records count.
    fn answer(&mut self, cluster: &Cluster) {
        let answers: Vec<(FastId, Term, Witnesses)> = self
            .appended
            .iter()
            .filter_map(|(id, (leader, at, term))| {
                let core = &cluster.replicas[leader].core;
                let held = core.term() == *term && core.durable() >= *at;
                let witnesses = core.witnesses().filter(|_| held)?;
                Some((*id, *term, witnesses))
            })
            .collect();
        for (id, term, witnesses) in answers {
            let _gone = self.appended.remove(&id);
            let _first = self.answered.insert(id, (term, witnesses));
            self.tally(id);
        }
    }

    /// A witness hears one write on its way, which may be lost.
    fn ask(&mut self, cluster: &mut Cluster, draws: &mut Draws) {
        if self.asks.is_empty() {
            return;
        }
        let (to, fast) = self.asks.swap_remove(draws.below(self.asks.len()));
        if draws.chance(10) {
            return;
        }
        let id = fast.id();
        let replica = cluster.replicas.get_mut(&to).unwrap();
        if let Witnessed::Recorded { term, incarnation } = replica.core.witness(fast.clone()) {
            replica.testimony.push(Testimony::new(fast, term));
            let records = self.recorded.entry(id).or_default();
            let _earlier = records.insert((to, incarnation), term);
            self.tally(id);
        }
    }

    fn tally(&mut self, id: FastId) {
        let Some((term, witnesses)) = self.answered.get(&id) else {
            return;
        };
        let records = self.recorded.get(&id).map_or(0, |records| {
            witnesses
                .voters()
                .iter()
                .filter(|(by, incarnation)| records.get(&(**by, **incarnation)) == Some(term))
                .count()
        });
        if records >= witnesses.needed() && !self.done.contains(&id) {
            self.done.push(id);
            self.early = self.early.saturating_add(1);
        }
    }

    /// The writes committed, in the order of the log, with their keys. A
    /// leader may take back a write it holds only in its snapshot, which
    /// commits it again: the machine applies only the first.
    fn committed(cluster: &Cluster) -> Vec<(FastId, Vec<u8>)> {
        let mut committed: Vec<(FastId, Vec<u8>)> = Vec::new();
        for entry in cluster.committed.values() {
            if let Payload::Fast(fast) = entry.payload()
                && !committed.iter().any(|(id, _)| *id == fast.id())
            {
                committed.push((fast.id(), fast.keys().iter().next().unwrap().clone()));
            }
        }
        committed
    }

    /// A write done stays: every leader's log holds it, or it committed.
    /// A leader's log holds a write once, and a write committed is done.
    fn check(&mut self, cluster: &Cluster) {
        let committed = Self::committed(cluster);
        let mut ids: Vec<FastId> = committed.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        for (id, _) in &committed {
            if !self.done.contains(id) {
                self.done.push(*id);
            }
        }
        for (leader, replica) in &cluster.replicas {
            let core = &replica.core;
            if core.standing() != Standing::Leader {
                continue;
            }
            let held: Vec<(FastId, Term)> = (core.base().last().index().get()
                ..=core.last().index().get())
                .filter_map(|at| {
                    let entry = core.entry(Index::new(at))?;
                    match entry.payload() {
                        Payload::Fast(fast) => Some((fast.id(), entry.term())),
                        Payload::Blank
                        | Payload::Command(_)
                        | Payload::Change(_)
                        | Payload::Drop(_) => None,
                    }
                })
                .collect();
            // An earlier leader may have, whose snapshot held the write.
            for (nth, (id, term)) in held.iter().enumerate() {
                assert!(
                    *term != core.term() || held[..nth].iter().all(|(other, _)| other != id),
                    "{leader} took back a write it held: {id:?}"
                );
            }
            for id in &self.done {
                assert!(
                    held.iter().any(|(other, _)| other == id) || ids.binary_search(id).is_ok(),
                    "{leader} leads in {:?} without the done write {id:?}",
                    core.term()
                );
            }
        }
    }

    /// Every write done committed, and of two writes of a key, the one
    /// sent after the other was done committed after it.
    fn check_order(&self, cluster: &Cluster) {
        let committed = Self::committed(cluster);
        for id in &self.done {
            assert!(
                committed.iter().any(|(held, _)| held == id),
                "the done write {id:?} never committed"
            );
        }
        let at = |id: &FastId| committed.iter().position(|(held, _)| held == id);
        for (later, key) in &committed {
            let before = self.after.get(later).copied().unwrap_or(0);
            for earlier in self.done.get(..before).unwrap_or_default() {
                let same = committed
                    .iter()
                    .any(|(held, other)| held == earlier && other == key);
                assert!(
                    !same || at(earlier) < at(later),
                    "{later:?}, sent after {earlier:?} was done, committed before it"
                );
            }
        }
    }
}

/// A random run of `voters` with writes on the fast path: a witness
/// writes each record to its disk before it answers.
fn run_fast(voters: u64, seed: u64, crashes: Crashes) {
    run_fast_handing(voters, seed, (crashes, Handovers::Off));
}

fn run_fast_handing(voters: u64, seed: u64, (crashes, handovers): (Crashes, Handovers)) {
    let mut cluster = Cluster::new(voters, seed);
    cluster.handovers = handovers;
    cluster.memory = Memory::of(seed);
    let draws = Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let _done = run_writers((cluster, draws), crashes, |_, _| {});
}

/// Runs writers in `cluster`, with `mishap` after each step. How many writes
/// were done before they committed.
fn run_writers(
    (mut cluster, mut draws): (Cluster, Draws),
    crashes: Crashes,
    mut mishap: impl FnMut(&mut Cluster, &mut Draws),
) -> usize {
    let mut writers = Writers::default();
    for _ in 0..3000 {
        match draws.below(10) {
            0 => writers.send(&mut cluster, &mut draws),
            1 | 2 => writers.ask(&mut cluster, &mut draws),
            _ => cluster.step(&mut draws, crashes),
        }
        mishap(&mut cluster, &mut draws);
        writers.answer(&cluster);
        writers.check(&cluster);
    }
    cluster.settle();
    writers.check(&cluster);
    writers.check_order(&cluster);
    writers.early
}

//= docs/cluster.md#when-a-disk-loses-data
//# no write that `sync` or `fast` answered is lost as long as the disks of a
//# majority hold what they held.
#[test]
fn random_runs_with_fast_writes_in_which_disks_lose_what_they_held_keep_what_is_done() {
    let (mut early, mut times) = (0_usize, 0_usize);
    for seed in 0..60 {
        for voters in [3, 4, 5] {
            let done = run_writers(
                losing::begun(voters, seed),
                Crashes::Some,
                |cluster, draws| {
                    times = times.saturating_add(losing::mishap(cluster, draws));
                },
            );
            early = early.saturating_add(done);
        }
    }
    assert!(times > 200, "only {times} disks lost something");
    assert!(early > 100, "only {early} writes were done early");
}

#[test]
fn random_runs_of_three_with_fast_writes_keep_what_is_done() {
    for seed in 0..100 {
        run_fast(3, seed, Crashes::Some);
    }
    for seed in 0..30 {
        run_fast(3, seed, Crashes::None);
    }
}

#[test]
fn random_runs_with_fast_writes_and_handovers_keep_what_is_done() {
    for seed in 0..60 {
        run_fast_handing(3, seed, (Crashes::Some, Handovers::On));
        run_fast_handing(5, seed, (Crashes::Some, Handovers::On));
    }
}

#[test]
fn random_runs_of_five_with_fast_writes_keep_what_is_done() {
    for seed in 0..60 {
        run_fast(5, seed, Crashes::Some);
    }
}

#[test]
fn a_witness_tells_its_records_and_takes_them_back_as_it_starts() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    let term = core.term();
    assert_eq!(core.witness(write(1, b"k")), recorded(core, term));
    let testimony = core.testimony();
    assert_eq!(testimony, [Testimony::new(write(1, b"k"), term)]);
    let mut restarted = Core::new(super::config(2, 2));
    restarted.remember(testimony);
    assert_eq!(
        restarted.testimony(),
        [Testimony::new(write(1, b"k"), term)]
    );
}

#[test]
fn a_witness_forgets_the_records_its_machine_holds() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(2)).unwrap().core;
    let term = core.term();
    for seq in [1, 2] {
        let _recorded = core.witness(write(seq, &[b'k', u8::try_from(seq).unwrap()]));
    }
    core.sweep(|id| id.seq() == 1);
    assert_eq!(
        core.testimony(),
        [Testimony::new(write(2, &[b'k', 2]), term)]
    );
}

/// What a replica in `incarnation` tells `leader` that holds all of its log.
fn holds(leader: &Core, incarnation: u64) -> Message {
    Message::Ack {
        term: leader.term(),
        answer: Answer::Holds(leader.last().index()),
        stamp: None,
        incarnation: Incarnation::new(incarnation),
        voice: Voice::Counts,
    }
}

/// Has `from` tell `cluster`'s n1, in `incarnation`, that it holds all of
/// n1's log.
fn acknowledge(cluster: &mut Cluster, from: u64, incarnation: u64) {
    let message = holds(&cluster.replicas[&node(1)].core, incarnation);
    let from = node(from);
    cluster.handle(node(1), Event::Received { from, message });
}

#[test]
fn a_leader_names_no_witness_that_lacks_all_of_its_log() {
    let mut cluster = committed_at_1000();
    let message = Message::Ack {
        term: cluster.replicas[&node(1)].core.term(),
        answer: Answer::Lacks(Index::ZERO),
        stamp: None,
        incarnation: Incarnation::new(2),
        voice: Voice::Counts,
    };
    let from = node(3);
    cluster.handle(node(1), Event::Received { from, message });
    assert_eq!(named(&cluster), None, "n2 alone is too few");
    acknowledge(&mut cluster, 3, 2);
    assert_eq!(named(&cluster), Some(vec![(node(2), 0), (node(3), 2)]));
}

#[test]
fn a_leader_names_no_learner_as_a_witness() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (voters, learners) = ([1, 2].map(node).into(), [node(3)].into());
    let (_, step) = core.change(voters, learners).unwrap();
    cluster.carry(node(1), step);
    for _ in 0..4 {
        deliver(&mut cluster);
        for id in 1..=3 {
            cluster.sync(node(id));
        }
    }
    acknowledge(&mut cluster, 3, 0);
    let core = &cluster.replicas[&node(1)].core;
    assert!(core.matched()[&node(3)] > Index::ZERO, "n3 holds the log");
    let witnesses = core.witnesses().unwrap();
    assert_eq!(witnesses.voters().keys().collect::<Vec<_>>(), [&node(2)]);
    assert_eq!(witnesses.needed(), 1);
}

/// Has n1 change the voters to `voters`, which it and n2 commit. What n1 and
/// n3 send each other is lost.
fn change(cluster: &mut Cluster, voters: &[u64]) {
    let voters: BTreeSet<NodeId> = voters.iter().copied().map(node).collect();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (_, step) = core.change(voters, BTreeSet::new()).unwrap();
    cluster.carry(node(1), step);
    for _ in 0..4 {
        cluster
            .flight
            .retain(|(from, to, _)| ![*from, *to].contains(&node(3)));
        deliver(cluster);
        for id in [1, 2] {
            cluster.sync(node(id));
        }
        let settled = cluster.replicas.get_mut(&node(1)).unwrap().core.settle();
        cluster.carry(node(1), settled);
    }
}

/// Whose records n1 says count.
fn named(cluster: &Cluster) -> Option<Vec<(NodeId, u64)>> {
    let witnesses = cluster.replicas[&node(1)].core.witnesses()?;
    assert_eq!(witnesses.needed(), 2, "of three voters");
    let voters = witnesses.voters().iter();
    Some(voters.map(|(id, heard)| (*id, heard.get())).collect())
}

#[test]
fn a_leader_names_each_witness_in_the_incarnation_it_heard_from() {
    let mut cluster = committed_at_1000();
    assert_eq!(named(&cluster), Some(vec![(node(2), 0), (node(3), 0)]));
    assert_eq!(cluster.replicas[&node(2)].core.witnesses(), None, "no lead");
    acknowledge(&mut cluster, 3, 2);
    assert_eq!(
        named(&cluster),
        Some(vec![(node(2), 0), (node(3), 2)]),
        "n3 lost its disk and came back"
    );
    acknowledge(&mut cluster, 3, 1);
    assert_eq!(
        named(&cluster),
        Some(vec![(node(2), 0), (node(3), 2)]),
        "what n3 told before comes too late"
    );
}

#[test]
fn a_leader_names_no_witnesses_while_its_members_change_or_before_an_entry_of_its_own_commits() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let voters = [1, 2].map(node).into();
    let (_, step) = core.change(voters, BTreeSet::new()).unwrap();
    cluster.carry(node(1), step);
    assert_eq!(
        cluster.replicas[&node(1)].core.witnesses(),
        None,
        "changing"
    );
    n2_takes_over(&mut cluster);
    assert_eq!(cluster.replicas[&node(2)].core.witnesses(), None, "too new");
}

#[test]
fn a_witness_that_joins_again_does_not_count_in_an_earlier_incarnation() {
    let mut cluster = committed_at_1000();
    acknowledge(&mut cluster, 3, 5);
    change(&mut cluster, &[1, 2]);
    change(&mut cluster, &[1, 2, 3]);
    acknowledge(&mut cluster, 3, 4);
    assert_eq!(
        named(&cluster),
        None,
        "a late answer, from before n3 lost its disk"
    );
    acknowledge(&mut cluster, 3, 5);
    assert_eq!(named(&cluster), Some(vec![(node(2), 0), (node(3), 5)]));
}

#[test]
fn a_leader_names_no_witnesses_until_it_leaves_the_old_voters_behind() {
    let mut cluster = committed_at_1000();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let voters = [1, 2].map(node).into();
    let (_, step) = core.change(voters, BTreeSet::new()).unwrap();
    cluster.carry(node(1), step);
    deliver(&mut cluster);
    for id in [1, 2] {
        cluster.sync(node(id));
    }
    cluster.flight.clear();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let joint = core.last().index();
    let (from, message) = (node(2), holds(core, 0));
    let _step = core.handle(Event::Received { from, message });
    assert_eq!(core.commit(), joint, "the old voters and the new hold it");
    assert_eq!(core.witnesses(), None, "yet to leave the old behind");
}
