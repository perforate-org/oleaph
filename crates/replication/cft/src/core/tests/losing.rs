//! Disks that lose what they held, one at a time or as many as leave a
//! majority whole, in the random runs of [`Cluster`].

use super::*;
use crate::position::Incarnation;

/// How much a disk loses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loss {
    /// All of it: a new one took its place.
    All,
    /// The log's end, and what it held besides from then on.
    End,
}

/// `id` stops, its disk loses as much as `loss` says, and it comes
/// back as [`crate::journal::recover_journal`] has it, unless too few
/// voters would be left that hold all they held.
fn lose(cluster: &mut Cluster, (id, loss): (NodeId, Loss), draws: &mut Draws) {
    let spared = cluster
        .replicas
        .iter()
        .filter(|(other, replica)| **other != id && replica.core.recall() == Recall::Whole)
        .count();
    if spared <= cluster.replicas.len().div_euclid(2) {
        return;
    }
    let _new = cluster.lost.insert(id);
    let new = Incarnation::new(cluster.now.as_millis());
    let replica = cluster.replicas.get_mut(&id).unwrap();
    replica.testimony.clear();
    let start = replica.base.last().index().since(Index::ZERO);
    let kept = draws.below(replica.disk.len().saturating_add(1));
    if loss == Loss::All || kept < start {
        replica.disk.clear();
        replica.base = Base::default();
    } else {
        replica.disk.truncate(kept);
    }
    replica.hard = match loss {
        Loss::All => Hard::default().incarnated(new),
        Loss::End => {
            let term = replica.disk.last().map_or(Term::ZERO, Entry::term);
            Hard::new(term, None)
                .kept(Keeping::Synced, Recall::Lost)
                .incarnated(new.max(replica.hard.incarnation().unnamed()))
        }
    };
    cluster.crash(id);
}

/// The leader holds all that was ever committed.
fn check_nothing_lost(cluster: &Cluster) {
    let leader = cluster.leader().unwrap();
    let core = &cluster.replicas[&leader].core;
    let start = core.base().last().index();
    for (at, entry) in cluster.committed.range(start.next().unwrap()..) {
        assert_eq!(core.entry(*at), Some(entry), "{leader} lacks {at}");
    }
}

/// A cluster of `voters` for a run with [`mishap`]s, and its draws.
pub(super) fn begun(voters: u64, seed: u64) -> (Cluster, Draws) {
    let mut cluster = Cluster::new(voters, seed);
    cluster.settle();
    cluster.memory = Memory::of(seed);
    cluster.flow(seed);
    cluster.handovers = Handovers::On;
    (cluster, Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1))
}

/// Now and then, a disk loses something. How often one that was whole did.
pub(super) fn mishap(cluster: &mut Cluster, draws: &mut Draws) -> usize {
    let ids: Vec<NodeId> = cluster.replicas.keys().copied().collect();
    // What a loose replica acknowledged may be on no disk at all.
    for id in &ids {
        if cluster.replicas[id].core.keeping() == Keeping::Loose {
            cluster.keep(*id, Keeping::Synced);
        }
    }
    if !draws.chance(1) {
        return 0;
    }
    let id = ids[draws.below(ids.len())];
    let loss = if draws.chance(50) {
        Loss::All
    } else {
        Loss::End
    };
    let before = cluster.replicas[&id].core.recall();
    lose(cluster, (id, loss), draws);
    usize::from(before == Recall::Whole && cluster.replicas[&id].core.recall() != before)
}

/// How often a run had a disk lose something.
fn run_losing(voters: u64, seed: u64) -> usize {
    let (mut cluster, mut draws) = begun(voters, seed);
    let mut times = 0_usize;
    for _ in 0..3000 {
        cluster.step(&mut draws, Crashes::Some);
        times = times.saturating_add(mishap(&mut cluster, &mut draws));
    }
    cluster.settle();
    check_nothing_lost(&cluster);
    times
}

//= docs/cluster.md#when-a-disk-loses-data
//# no write that `sync` or `fast` answered is lost as long as the disks of a
//# majority hold what they held.
#[test]
fn random_runs_in_which_disks_lose_what_they_held_lose_nothing_written() {
    let mut times = 0_usize;
    for seed in 0..150 {
        times = times.saturating_add(run_losing(3, seed));
        times = times.saturating_add(run_losing(5, seed));
    }
    assert!(times > 400, "only {times} disks lost something");
}

/// Delivers what is in flight, and what comes of it, as `reaches` says of
/// each message, and loses the rest, in `rounds` heartbeats of the leader.
/// Each writes its log down in between.
fn carry_on(
    cluster: &mut Cluster,
    rounds: u32,
    reaches: impl Fn(NodeId, NodeId, &Message) -> bool,
) {
    for _ in 0..rounds {
        cluster.now = cluster.now.after(HEARTBEAT);
        let now = cluster.now;
        cluster.handle(node(1), Event::Tick(now));
        for (from, to, message) in std::mem::take(&mut cluster.flight) {
            if reaches(from, to, &message) {
                cluster.handle(to, Event::Received { from, message });
            }
        }
        for id in (1..=5).map(node) {
            cluster.sync(id);
        }
    }
    cluster.flight.clear();
}

/// Delivers what is in flight between n2 and `voters`, and loses the rest.
fn of_n2(cluster: &mut Cluster, voters: &[u64]) {
    let voters: Vec<NodeId> = voters.iter().copied().map(node).collect();
    for (from, to, message) in std::mem::take(&mut cluster.flight) {
        if from == node(2) && voters.contains(&to) || to == node(2) && voters.contains(&from) {
            cluster.handle(to, Event::Received { from, message });
        }
    }
}

/// n3 votes for n2 in term 2 and forgets that as its disk loses all. n4 hears
/// from n1, which leads term 1, but lacks what n1 appended since: it may vote
/// for n2 yet, which would lead then. So n1 does not make n3 whole, and
/// commits nothing with it, before n4 holds more than n2 does.
#[test]
fn a_vote_that_a_disk_lost_elects_nobody_over_what_is_committed() {
    let mut cluster = Cluster::begun(5, 1);
    cluster.now = Time::from_millis(1000);
    let now = cluster.now;
    for id in 1..=5 {
        cluster.handle(node(id), Event::Tick(now));
    }
    // Nobody but n1 has an answer.
    let of_the_first = |from, to, message: &Message| {
        from == node(1)
            || to == node(1) && !matches!(message, Message::PreVote(_) | Message::RequestVote(_))
    };
    carry_on(&mut cluster, 10, of_the_first);
    assert_eq!(cluster.leader(), Some(node(1)));
    let committed = cluster.replicas[&node(1)].core.commit();
    assert_eq!(cluster.replicas[&node(4)].core.last().index(), committed);

    // The others' clocks run ahead: they wait for n1 no more.
    let late = cluster.now.after(300);
    for id in 2..=5 {
        cluster.handle(node(id), Event::Tick(late));
    }
    of_n2(&mut cluster, &[3, 5]);
    of_n2(&mut cluster, &[3, 5]);
    assert_eq!(
        cluster.replicas[&node(2)].core.standing(),
        Standing::Candidate
    );
    let asked = |(_, to, message): &&(NodeId, NodeId, Message)| {
        *to == node(4) && matches!(message, Message::RequestVote(_))
    };
    let request = cluster.flight.iter().find(asked).unwrap().2.clone();
    of_n2(&mut cluster, &[3]);
    of_n2(&mut cluster, &[3]);
    assert_eq!(
        cluster.replicas[&node(3)]
            .core
            .hard()
            .vote()
            .map(Ballot::candidate),
        Some(node(2))
    );
    cluster.flight.clear();
    lose(&mut cluster, (node(3), Loss::All), &mut Draws(1));
    assert_eq!(cluster.replicas[&node(3)].core.recall(), Recall::Empty);

    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .propose([[7]])
        .unwrap();
    cluster.carry(node(1), step);
    let without_the_second = |from, to| from != node(2) && to != node(2);
    carry_on(&mut cluster, 4, |from, to, message| {
        let grows = matches!(message, Message::Append(append) if !append.entries().is_empty());
        without_the_second(from, to) && !(to == node(4) && grows)
    });
    let recall = |of: &Cluster| of.replicas[&node(3)].core.recall();
    assert_eq!(recall(&cluster), Recall::Empty, "n4 may vote for n2 yet");
    assert_eq!(cluster.replicas[&node(1)].core.commit(), committed);

    carry_on(&mut cluster, 8, |from, to, _| without_the_second(from, to));
    assert_eq!(recall(&cluster), Recall::Whole);
    assert!(cluster.replicas[&node(1)].core.commit() > committed);
    let later = cluster.now.after(1000);
    cluster.handle(node(4), Event::Tick(later));
    cluster.flight.clear();
    let from = node(2);
    cluster.handle(
        node(4),
        Event::Received {
            from,
            message: request,
        },
    );
    of_n2(&mut cluster, &[4]);
    assert_eq!(
        cluster.replicas[&node(2)].core.standing(),
        Standing::Candidate
    );
}
