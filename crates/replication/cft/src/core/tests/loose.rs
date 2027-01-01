//! What replicas that commit from memory may count on, and what one that
//! crashed forgot until a leader brings it up again.

use super::*;

/// n1 elected, n1 and n2 loose, their disks with the founding entry and the
/// blank one: they commit a command from memory.
pub(super) fn loose_commit() -> Cluster {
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
