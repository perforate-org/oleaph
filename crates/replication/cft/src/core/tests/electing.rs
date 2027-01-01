//! How soon a shard without a leader has one again.

use super::*;
use crate::core::config::Waits;

/// n2 and n3 hold what n1, which is gone, led with; n3 lacks the last entry.
/// n2 stopped waiting, asked n3, and was refused.
fn n2_asked_too_soon() -> Cluster {
    let mut cluster = elected();
    deliver(&mut cluster);
    cluster.sync(node(2));
    cluster.sync(node(3));
    let (_, step) = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .propose([b"x".to_vec()])
        .unwrap();
    cluster.carry(node(1), step);
    cluster.flight.retain(|(_, to, _)| *to == node(2));
    deliver(&mut cluster);
    cluster.sync(node(2));
    cluster.flight.clear();
    let deadline = cluster.replicas[&node(2)].core.deadline;
    cluster.handle(node(2), Event::Tick(deadline));
    among(&mut cluster, &[2, 3], 2);
    let standing = |id| cluster.replicas[&node(id)].core.standing();
    assert_eq!(standing(2), Standing::PreCandidate, "n3 refused");
    assert_eq!(standing(3), Standing::Follower, "n3 still waits");
    cluster
}

/// Delivers what those of `ids` send each other, `rounds` times.
fn among(cluster: &mut Cluster, ids: &[u64], rounds: u32) {
    for _ in 0..rounds {
        cluster
            .flight
            .retain(|(from, to, _)| [from, to].iter().all(|id| ids.contains(&id.get())));
        deliver(cluster);
    }
}

#[test]
fn one_with_more_in_its_log_asks_again_as_soon_as_another_stops_waiting() {
    let mut cluster = n2_asked_too_soon();
    let deadline = cluster.replicas[&node(3)].core.deadline;
    assert!(
        deadline < cluster.replicas[&node(2)].core.deadline,
        "n3 stops first"
    );
    cluster.handle(node(3), Event::Tick(deadline));
    // n3 asks; n2 asks back; n3 would vote; n2 stands; n3 votes.
    among(&mut cluster, &[2, 3], 5);
    assert_eq!(cluster.leader(), Some(node(2)), "without another wait");
}

/// n1 of five voters, which stands in term 1.
fn standing() -> Core {
    let mut core = founded(1, 5, 7);
    let deadline = core.deadline;
    let _asks = core.handle(Event::Tick(deadline));
    for from in [2, 3] {
        let _stands = core.handle(Event::Received {
            from: node(from),
            message: Message::PreVoted {
                term: Term::new(1),
                verdict: Verdict::Granted(Disk::Kept),
                incarnation: Incarnation::new(0),
                asked: Incarnation::new(0),
            },
        });
    }
    assert_eq!(
        core.standing(),
        Standing::Candidate,
        "a quorum would vote for it"
    );
    core
}

/// `from` refuses `core` its vote.
fn refuse(core: &mut Core, from: u64) {
    let _nothing = core.handle(Event::Received {
        from: node(from),
        message: Message::Vote {
            term: core.term(),
            verdict: Verdict::Refused,
            testimony: Vec::new(),
            asked: Incarnation::new(0),
        },
    });
}

#[test]
fn a_candidate_that_those_who_answered_do_not_elect_asks_again_soon() {
    let mut waits = BTreeSet::new();
    for seed in 1..40 {
        let mut core = standing();
        core.waits = Waits::new(seed);
        let (now, patient) = (core.now, core.deadline);
        refuse(&mut core, 4);
        assert_eq!(core.deadline, patient, "n2 and n3 would vote for it");
        refuse(&mut core, 2);
        let wait = core.deadline.as_millis().saturating_sub(now.as_millis());
        assert!((HEARTBEAT..=HEARTBEAT * 2).contains(&wait), "{wait}");
        let _new = waits.insert(wait);
    }
    assert!(
        waits.len() > 10,
        "two that split the votes seldom draw the same: {waits:?}"
    );
}

/// `from` votes for `core`.
fn grant(core: &mut Core, from: u64) {
    let _leads = core.handle(Event::Received {
        from: node(from),
        message: Message::Vote {
            term: core.term(),
            verdict: Verdict::Granted(Disk::Kept),
            testimony: Vec::new(),
            asked: Incarnation::new(0),
        },
    });
}

#[test]
fn a_candidate_is_elected_by_one_that_answers_late() {
    let mut core = standing();
    refuse(&mut core, 2);
    grant(&mut core, 3);
    assert_eq!(core.standing(), Standing::Candidate, "no quorum yet");
    grant(&mut core, 5);
    assert_eq!(core.standing(), Standing::Leader);
}

#[test]
fn a_candidate_waits_for_one_that_would_vote_for_it_while_that_may_elect_it() {
    let mut core = standing();
    let patient = core.deadline;
    grant(&mut core, 4);
    refuse(&mut core, 2);
    assert_eq!(core.deadline, patient, "n3 may still elect it");
}

#[test]
fn a_driver_is_told_when_the_next_wait_is_over() {
    let mut core = founded(1, 3, 7);
    let pulse = core.config.pulse();
    assert_eq!(core.pause(), pulse, "the wait takes longer");
    let deadline = core.deadline;
    let shortly = Time::from_millis(deadline.as_millis() - 3);
    let _nothing = core.handle(Event::Tick(shortly));
    assert_eq!(core.pause(), Duration::from_millis(3));
    core.now = deadline;
    assert_eq!(core.pause(), Duration::from_millis(1), "never at once");
}
