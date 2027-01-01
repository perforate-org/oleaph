//! A replica the members left out drops its log and keeps what it must
//! not forget: the scenarios of `specs/raft/raft.qnt` from `twoCommitted`
//! on, where n1 and n4 took the place of n1, n2 and n3, and n2 heard of
//! none of it.

use super::super::{FoundError, Sprout};
use super::*;

/// Delivers what is in flight between `reached` alone, syncing each, for
/// as long as it takes.
fn deliver_among(cluster: &mut Cluster, reached: &[u64]) {
    let reached: BTreeSet<NodeId> = reached.iter().copied().map(node).collect();
    for _ in 0..10 {
        for (from, to, message) in std::mem::take(&mut cluster.flight) {
            if reached.contains(&from) && reached.contains(&to) {
                cluster.handle(to, Event::Received { from, message });
            }
        }
        for id in &reached {
            cluster.sync(*id);
        }
    }
}

/// n1 leads the voters n1 and n4, committed at index 4. n3 holds the
/// joint entry before it, at 3, and n2 what came before, at 2.
fn two_committed() -> Cluster {
    let mut cluster = committed_at_1000();
    cluster.join(node(4), 99);
    cluster.replicas.get_mut(&node(4)).unwrap().whole();
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .change([1, 4].map(node).into(), BTreeSet::new())
        .unwrap();
    cluster.carry(node(1), step);
    // Once the joint entry commits, n1 sends n3 nothing more.
    deliver_among(&mut cluster, &[1, 3, 4]);
    cluster.flight.clear();
    let ends = |id| cluster.replicas[&node(id)].core.last().index().get();
    assert_eq!([1, 2, 3, 4].map(ends), [4, 2, 3, 4], "who holds what");
    assert_eq!(cluster.replicas[&node(1)].core.commit(), Index::new(4));
    cluster
}

fn inquiry(incarnation: u64) -> Message {
    Message::Inquiry {
        term: Term::new(1),
        incarnation: Incarnation::new(incarnation),
    }
}

/// What `id` says to `event`.
fn answers(cluster: &mut Cluster, id: u64, from: u64, message: Message) -> Vec<Message> {
    cluster.flight.clear();
    let event = Event::Received {
        from: node(from),
        message,
    };
    cluster.handle(node(id), event);
    std::mem::take(&mut cluster.flight)
        .into_iter()
        .map(|(_, _, answer)| answer)
        .collect()
}

/// n3 as it asked whether the members still name it, and heard.
fn dropped() -> Cluster {
    let mut cluster = two_committed();
    let step = cluster.replicas[&node(3)].core.inquire((1..=4).map(node));
    assert_eq!(step.sends().len(), 3, "it asks each but itself");
    cluster.carry(node(3), step);
    deliver(&mut cluster);
    deliver(&mut cluster);
    cluster
}

#[test]
fn a_replica_left_out_drops_its_log_and_keeps_where_it_ended() {
    let mut asked = two_committed();
    let ended = asked.replicas[&node(3)].core.last();
    assert_eq!(
        answers(&mut asked, 1, 3, inquiry(0)),
        [Message::Dismiss {
            term: Term::new(1),
            incarnation: Incarnation::new(1),
            left: Index::new(4),
        }],
        "the leader lets it go"
    );
    let mut cluster = dropped();
    for when in ["at once", "after a crash"] {
        let replica = &cluster.replicas[&node(3)];
        assert_eq!(replica.core.last(), Position::ORIGIN, "no log, {when}");
        assert!(replica.disk.is_empty(), "nor on disk, {when}");
        assert_eq!(replica.core.commit(), Index::ZERO, "{when}");
        assert_eq!(replica.core.hard().ended(), ended, "{when}");
        assert_eq!(replica.core.hard().incarnation().get(), 1, "{when}");
        assert_eq!(replica.core.hard().left(), Index::new(4), "{when}");
        assert_eq!(replica.core.term(), Term::new(1), "{when}");
        cluster.crash(node(3));
    }
    let core = &cluster.replicas[&node(3)].core;
    let asks = core.inquire([node(1)]);
    assert!(asks.sends().is_empty(), "it has nothing left to drop");
}

#[test]
fn a_replica_that_dropped_its_log_founds_nothing() {
    let mut cluster = dropped();
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    assert_eq!(core.found(group(3)), Err(FoundError::Founded));
}

#[test]
fn a_leader_dismisses_nobody_the_committed_members_name() {
    let mut cluster = two_committed();
    assert_eq!(answers(&mut cluster, 1, 4, inquiry(0)), [], "a member");
    assert_eq!(answers(&mut cluster, 4, 3, inquiry(0)), [], "no leader");
    let step = cluster.replicas[&node(1)].core.inquire([node(4)]);
    assert!(step.sends().is_empty(), "a leader asks nobody");
    // A change under way may still fail to commit.
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (_, _step) = core.change([node(1)].into(), BTreeSet::new()).unwrap();
    assert_eq!(answers(&mut cluster, 1, 3, inquiry(0)), []);
}

/// n2 takes n1, n2 and n3 for the voters still: with n3's vote it would
/// lead a majority of them, and it lacks what n1 and n4 committed.
#[test]
fn a_dropped_log_still_refuses_a_candidate_behind_it() {
    let mut cluster = dropped();
    cluster
        .replicas
        .get_mut(&node(3))
        .unwrap()
        .core
        .sprout(Sprout::Votes);
    let behind = cluster.replicas[&node(2)].core.last();
    let ended = cluster.replicas[&node(3)].core.hard().ended();
    let verdict = |answered: Vec<Message>| match answered.as_slice() {
        [Message::PreVoted { verdict, .. } | Message::Vote { verdict, .. }] => *verdict,
        other => panic!("a verdict, not {other:?}"),
    };
    for (later, last, expected) in [
        (2, behind, Verdict::Refused),
        (3, ended, Verdict::Granted(Disk::Kept)),
    ] {
        let term = Term::new(later);
        let plea = Plea::Vote;
        for ask in [
            Message::PreVote(Ask::new(term, last, plea, Incarnation::new(0))),
            Message::RequestVote(Ask::new(term, last, plea, Incarnation::new(0))),
        ] {
            let asked = format!("{ask:?}");
            let answered = answers(&mut cluster, 3, 2, ask);
            assert_eq!(verdict(answered), expected, "{asked}");
        }
    }
}

#[test]
fn a_replica_does_not_stand_on_less_than_it_dropped() {
    for (held, expected) in [(2, Standing::Follower), (3, Standing::PreCandidate)] {
        let mut cluster = dropped();
        let entries = cluster.replicas[&node(1)].disk[..held].to_vec();
        let append = Append::new(Term::new(1), Position::ORIGIN, entries, Index::new(2));
        let _acks = answers(&mut cluster, 3, 1, Message::Append(append));
        let deadline = cluster.replicas[&node(3)].core.deadline;
        cluster.handle(node(3), Event::Tick(deadline));
        let standing = cluster.replicas[&node(3)].core.standing();
        assert_eq!(standing, expected, "with {held} entries of 3");
    }
}

#[test]
fn a_replica_that_joins_again_counts_for_what_it_holds_since() {
    let mut cluster = dropped();
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (_, step) = core
        .change([1, 4].map(node).into(), [node(3)].into())
        .unwrap();
    cluster.carry(node(1), step);
    let sent = std::mem::take(&mut cluster.flight);
    let ack = |incarnation| Message::Ack {
        term: Term::new(1),
        answer: Answer::Holds(Index::new(3)),
        stamp: None,
        incarnation: Incarnation::new(incarnation),
        voice: Voice::Counts,
    };
    let _sends = answers(&mut cluster, 1, 3, ack(0));
    let matched = |leads: &Cluster| leads.replicas[&node(1)].core.matched()[&node(3)];
    assert_eq!(matched(&cluster), Index::ZERO, "of the log it dropped");
    cluster.flight = sent;
    deliver_among(&mut cluster, &[1, 3, 4]);
    assert_eq!(matched(&cluster), Index::new(5), "of the log it took");
    let last = cluster.replicas[&node(3)].core.last();
    assert_eq!(last.index(), Index::new(5), "the whole log");
}

/// n3 never heard that it was dismissed, and joins again: it answers in
/// the incarnation the leader named, whether or not it holds what the
/// leader's entries follow, and the dismissal drops nothing any more.
#[test]
fn a_late_dismissal_drops_nothing() {
    let late = Message::Dismiss {
        term: Term::new(1),
        incarnation: Incarnation::new(1),
        left: Index::new(4),
    };
    let mut cluster = two_committed();
    assert_eq!(
        answers(&mut cluster, 1, 3, inquiry(0)),
        std::slice::from_ref(&late)
    );
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let (_, step) = core
        .change([1, 4].map(node).into(), [node(3)].into())
        .unwrap();
    cluster.carry(node(1), step);
    let first = cluster
        .flight
        .iter()
        .position(|(_, to, _)| *to == node(3))
        .unwrap();
    let (_, _, append) = cluster.flight.remove(first);
    let answered = answers(&mut cluster, 3, 1, append);
    assert!(
        matches!(answered.as_slice(), [Message::Ack { answer: Answer::Lacks(_), incarnation, .. }] if incarnation.get() == 1),
        "{answered:?}"
    );
    let before = cluster.replicas[&node(3)].core.last();
    let _nothing = answers(&mut cluster, 3, 1, late);
    assert_eq!(cluster.replicas[&node(3)].core.last(), before, "kept");
}

/// The leader changes the members to `voters` and `learners`.
fn change(cluster: &mut Cluster, voters: &[u64], learners: &[u64]) {
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let set = |ids: &[u64]| ids.iter().copied().map(node).collect();
    let (_, step) = leader.change(set(voters), set(learners)).unwrap();
    cluster.carry(node(1), step);
}

/// What n1 holds after its first `prev` entries, as it would send it.
fn append(cluster: &Cluster, prev: u64, named: Option<Incarnation>) -> Message {
    let core = &cluster.replicas[&node(1)].core;
    let at = Index::new(prev);
    let term = if prev == 0 { Term::ZERO } else { Term::new(1) };
    let entries = core.log.after(at).to_vec();
    let sent = Append::new(
        Term::new(1),
        Position::new(at, term),
        entries,
        core.commit(),
    );
    Message::Append(sent.addressed(named))
}

/// n3 never heard that it was left out: what brings it back drops its old
/// log, before it tells of any of it or writes it, and the same change in
/// the leader's whole log drops nothing more.
#[test]
fn a_replica_back_drops_its_old_log_once() {
    let mut cluster = two_committed();
    let ended = cluster.replicas[&node(3)].core.last();
    change(&mut cluster, &[1, 4], &[3]);
    let back = append(&cluster, 3, None);
    assert_eq!(answers(&mut cluster, 3, 1, back), [], "it tells nothing");
    let replica = &cluster.replicas[&node(3)];
    let hard = replica.core.hard();
    assert_eq!(replica.core.last(), Position::ORIGIN);
    assert!(replica.disk.is_empty() && replica.unsynced.is_empty());
    assert_eq!((hard.ended(), hard.left()), (ended, Index::new(4)));
    assert_eq!(hard.incarnation().get(), 2);
    cluster.crash(node(3));
    let entries = append(&cluster, 0, None);
    let _acks = answers(&mut cluster, 3, 1, entries);
    cluster.sync(node(3));
    let (taken, whole) = (&cluster.replicas[&node(3)], &cluster.replicas[&node(1)]);
    assert_eq!(taken.core.last(), whole.core.last(), "the whole log");
    assert_eq!(taken.core.hard().incarnation().get(), 2, "one drop");
}

/// The leader named n3 a later incarnation as it dismissed it: n3 starts
/// that one as it drops its log, or a later one of its own.
#[test]
fn a_replica_back_starts_the_incarnation_the_leader_named() {
    for (named, expected) in [(0, 2), (1, 2), (5, 5)] {
        let mut cluster = two_committed();
        change(&mut cluster, &[1, 4], &[3]);
        let back = append(&cluster, 3, Some(Incarnation::new(named)));
        let _none = answers(&mut cluster, 3, 1, back);
        let core = &cluster.replicas[&node(3)].core;
        assert_eq!(core.last(), Position::ORIGIN, "named {named}");
        assert_eq!(core.hard().incarnation().get(), expected, "named {named}");
    }
}

/// n3 slept through all of it: one append leaves it out, takes it back to
/// learn and lets it vote.
#[test]
fn a_replica_that_slept_through_its_return_drops_its_old_log() {
    let mut cluster = two_committed();
    change(&mut cluster, &[1, 4], &[3]);
    deliver_among(&mut cluster, &[1, 4]);
    change(&mut cluster, &[1, 3, 4], &[]);
    let leader = &cluster.replicas[&node(1)].core;
    assert!(leader.members().votes(node(3)), "it votes");
    let slept = append(&cluster, 2, None);
    let _none = answers(&mut cluster, 3, 1, slept);
    let core = &cluster.replicas[&node(3)].core;
    assert_eq!(core.last(), Position::ORIGIN);
    assert_eq!(core.hard().left(), Index::new(4), "not the joint entry");
}

/// A learner that starts to vote was never out, nor was a newcomer before
/// it came.
#[test]
fn a_replica_that_was_never_out_keeps_its_log() {
    let mut cluster = committed_at_1000();
    cluster.join(node(4), 99);
    cluster.replicas.get_mut(&node(4)).unwrap().whole();
    for (voters, learners) in [
        (&[1, 2, 3][..], &[4][..]),
        (&[1, 2, 3, 4], &[]),
        (&[1, 2, 3], &[4]),
    ] {
        change(&mut cluster, voters, learners);
        deliver_among(&mut cluster, &[1, 2, 3, 4]);
    }
    for id in 1..=4 {
        let core = &cluster.replicas[&node(id)].core;
        assert_eq!(core.last(), cluster.replicas[&node(1)].core.last(), "{id}");
        assert_eq!(core.hard().incarnation().get(), 0, "{id}");
    }
}

/// n1 leaves itself out: a snapshot in place of what came before that
/// change is fine, and none in place of the change.
#[test]
fn a_replica_left_out_keeps_the_change_that_says_so() {
    let mut cluster = committed_at_1000();
    change(&mut cluster, &[2, 3], &[]);
    deliver_among(&mut cluster, &[1, 2, 3]);
    let core = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    assert_eq!(
        core.commit(),
        Index::new(4),
        "the change that leaves it out"
    );
    assert_eq!(core.compact(Index::new(4)).err(), Some(CompactError::Left));
    let _step = core.compact(Index::new(3)).unwrap();
}

#[test]
fn a_dismissal_of_an_earlier_term_drops_nothing() {
    let mut cluster = two_committed();
    let core = &mut cluster.replicas.get_mut(&node(3)).unwrap().core;
    core.observe(Term::new(2));
    let before = core.last();
    let late = Message::Dismiss {
        term: Term::new(1),
        incarnation: Incarnation::new(1),
        left: Index::new(4),
    };
    let _nothing = answers(&mut cluster, 3, 1, late);
    assert_eq!(cluster.replicas[&node(3)].core.last(), before, "kept");
}

/// Asked twice, the leader names one incarnation, later than any the
/// replica told of.
#[test]
fn a_leader_names_an_incarnation_later_than_it_heard_of() {
    let mut cluster = two_committed();
    for (told, named) in [(0, 1), (0, 1), (4, 5), (2, 5)] {
        let answered = answers(&mut cluster, 1, 3, inquiry(told));
        let expected = Message::Dismiss {
            term: Term::new(1),
            incarnation: Incarnation::new(named),
            left: Index::new(4),
        };
        assert_eq!(answered, [expected], "told of {told}");
    }
}

/// An inquiry carries the asker's term, which deposes nobody.
#[test]
fn an_inquiry_of_a_later_term_leaves_the_leader_be() {
    let mut cluster = two_committed();
    let late = Message::Inquiry {
        term: Term::new(9),
        incarnation: Incarnation::new(0),
    };
    let _answered = answers(&mut cluster, 1, 3, late);
    let core = &cluster.replicas[&node(1)].core;
    assert_eq!(
        (core.standing(), core.term()),
        (Standing::Leader, Term::new(1))
    );
}

/// Has a random replica ask every other whether the members still name
/// it: it drops its log if they do not.
fn inquire(cluster: &mut Cluster, draws: &mut Draws) {
    let ids: Vec<NodeId> = cluster.replicas.keys().copied().collect();
    let id = ids[draws.below(ids.len())];
    let step = cluster.replicas[&id].core.inquire(ids);
    cluster.carry(id, step);
}

/// Random runs of three voters and two more replicas, with changes of
/// members now and then, and replicas left out that drop their logs.
fn run_with_changes(seed: u64) {
    let mut cluster = Cluster::new(3, seed);
    cluster.memory = Memory::of(seed);
    cluster.flow(seed);
    for id in [4, 5] {
        cluster.join(node(id), seed.wrapping_add(id));
    }
    let mut draws = Draws(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..3000 {
        match draws.below(100) {
            0..3 => cluster.reconfigure(&mut draws),
            3..6 => inquire(&mut cluster, &mut draws),
            _ => cluster.step(&mut draws, Crashes::Some),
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
