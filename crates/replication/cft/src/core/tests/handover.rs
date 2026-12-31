//! A leader hands its lead to another voter, which stands at once.

use super::super::HandError;
use super::*;

/// n1, the leader at 1000, hands its lead to n2.
fn handing_to_n2() -> Cluster {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    let step = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .hand_over(node(2))
        .unwrap();
    cluster.carry(node(1), step);
    cluster
}

#[test]
fn a_leader_hands_its_lead_to_a_voter_that_holds_its_log() {
    let mut cluster = handing_to_n2();
    // n2 held the whole log already: n1 told it to stand and stepped down.
    let n1 = &cluster.replicas[&node(1)].core;
    assert_eq!(n1.standing(), Standing::Follower, "n1 stepped down");
    assert_eq!(
        n1.read(),
        Err(ReadError::NotLeader(NotLeader::Unknown)),
        "and reads nothing"
    );
    assert!(
        cluster.flight.iter().any(|(_, to, message)| *to == node(2)
            && matches!(message, Message::Handover { term } if *term == Term::new(1))),
        "{:?}",
        cluster.flight
    );
    // n3 still waits for n1, within its lease, yet votes for n2: the
    // handover, the requests for votes, the votes.
    for _ in 0..3 {
        deliver(&mut cluster);
    }
    let n2 = &cluster.replicas[&node(2)].core;
    assert_eq!(n2.standing(), Standing::Leader, "n2 won at once");
    assert_eq!(n2.term(), Term::new(2));
    assert_eq!(cluster.leader(), Some(node(2)));
    cluster.settle();
}

#[test]
fn a_leader_that_hands_over_takes_no_write_until_it_gives_up() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    // n1 commits an entry n2 never hears of.
    cluster.propose();
    cluster.flight.retain(|(_, to, _)| *to != node(2));
    deliver(&mut cluster);
    cluster.sync(node(1));
    cluster.sync(node(3));
    deliver(&mut cluster);
    let n1 = cluster.replicas.get_mut(&node(1)).unwrap();
    let step = n1.core.hand_over(node(2)).unwrap();
    assert_eq!(
        n1.core
            .propose([b"x".to_vec()])
            .map(|(proposed, _)| proposed),
        Err(NotLeader::Handing(node(2))),
        "it takes no write meanwhile"
    );
    assert_eq!(
        n1.core.read(),
        Err(ReadError::NotLeader(NotLeader::Handing(node(2))))
    );
    assert_eq!(
        n1.core.hand_over(node(3)).map(|_| ()),
        Err(HandError::NotLeader(NotLeader::Handing(node(2)))),
        "nor hands over twice"
    );
    drop(step);
    assert_eq!(n1.core.standing(), Standing::Leader, "n2 lacks an entry");
    // n2 never hears, n3 does: past the longest patience, n1 leads on.
    cluster.flight.clear();
    cluster.handle(node(1), Event::Tick(Time::from_millis(1200)));
    cluster.flight.retain(|(_, to, _)| *to == node(3));
    deliver(&mut cluster);
    deliver(&mut cluster);
    cluster.flight.clear();
    cluster.handle(node(1), Event::Tick(Time::from_millis(1000 + 300)));
    let leader = cluster.replicas.get_mut(&node(1)).unwrap();
    assert!(leader.core.propose([b"y".to_vec()]).is_ok(), "it gave up");
}

#[test]
fn a_leader_hands_over_once_the_voter_catches_up() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    cluster.propose();
    // The entry reaches n3 alone.
    cluster.flight.retain(|(_, to, _)| *to == node(3));
    deliver(&mut cluster);
    cluster.sync(node(3));
    deliver(&mut cluster);
    let step = cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .core
        .hand_over(node(2))
        .unwrap();
    cluster.carry(node(1), step);
    assert_eq!(
        cluster.replicas[&node(1)].core.standing(),
        Standing::Leader,
        "n2 lacks the entry"
    );
    // It sends n2 the entry; once n2's disk holds it, n1 hands over.
    for _ in 0..4 {
        if cluster.replicas[&node(1)].core.standing() == Standing::Follower {
            break;
        }
        deliver(&mut cluster);
        cluster.sync(node(2));
    }
    assert_eq!(
        cluster.replicas[&node(1)].core.standing(),
        Standing::Follower
    );
    for _ in 0..3 {
        deliver(&mut cluster);
    }
    assert_eq!(cluster.leader(), Some(node(2)));
}

#[test]
fn a_leader_hands_its_lead_only_to_another_voter_once_settled() {
    let mut fresh = elected();
    let elect = fresh.replicas.get_mut(&node(1)).unwrap();
    assert_eq!(
        elect.core.hand_over(node(2)).map(|_| ()),
        Err(HandError::Unsettled),
        "nothing of its term is committed"
    );
    let mut cluster = committed_at_1000();
    let n1 = cluster.replicas.get_mut(&node(1)).unwrap();
    for to in [1, 4] {
        assert_eq!(
            n1.core.hand_over(node(to)).map(|_| ()),
            Err(HandError::NoVoter(node(to)))
        );
    }
    let n2 = cluster.replicas.get_mut(&node(2)).unwrap();
    assert_eq!(
        n2.core.hand_over(node(3)).map(|_| ()),
        Err(HandError::NotLeader(NotLeader::Follows(node(1))))
    );
}

#[test]
fn only_the_leader_of_the_term_makes_a_follower_stand() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    for (from, term) in [(3, 1), (1, 0), (1, 2)] {
        cluster.handle(
            node(2),
            Event::Received {
                from: node(from),
                message: Message::Handover {
                    term: Term::new(term),
                },
            },
        );
        assert_eq!(
            cluster.replicas[&node(2)].core.standing(),
            Standing::Follower,
            "from n{from} in term {term}"
        );
    }
}

#[test]
fn a_waiting_follower_votes_for_the_replica_handed_the_lead_alone() {
    let mut cluster = committed_at_1000();
    cluster.flight.clear();
    let last = cluster.replicas[&node(2)].core.last();
    for (plea, granted) in [(Plea::Vote, false), (Plea::Handed, true)] {
        cluster.handle(
            node(3),
            Event::Received {
                from: node(2),
                message: Message::RequestVote(Ask::new(
                    Term::new(2),
                    last,
                    plea,
                    Incarnation::new(0),
                )),
            },
        );
        let answered = cluster.flight.iter().any(|(_, to, message)| {
            *to == node(2)
                && matches!(
                    message,
                    Message::Vote {
                        verdict: Verdict::Granted(Disk::Kept),
                        ..
                    }
                )
        });
        assert_eq!(answered, granted, "{plea:?}");
    }
}
