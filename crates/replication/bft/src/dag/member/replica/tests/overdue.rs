//! What a replica asks for while messages wait to be handed to it.

use super::*;

/// Carries the messages on their way between the first three replicas, and
/// adds those to the fourth to `held`. Whether any was on its way.
fn pass_by(cluster: &Cluster, held: &mut Vec<(NodeId, Message)>) -> bool {
    let flights: Vec<_> = cluster.net.flights.lock().drain(..).collect();
    let moved = !flights.is_empty();
    let (late, soon): (Vec<_>, Vec<_>) = flights.into_iter().partition(|(_, to, _)| to.get() == 4);
    held.extend(late.into_iter().map(|(from, _, message)| (from, message)));
    for (from, to, message) in soon {
        cluster.replica(to.get()).receive(from, message);
    }
    moved
}

/// Has the first three replicas wait no longer for the leaders of a round.
fn hurry(cluster: &Cluster) {
    for seat in 1..=3 {
        let timer = cluster.net.timers.lock().remove(&NodeId::new(seat));
        if let Some((round, _)) = timer {
            cluster.replica(seat).expire(round);
        }
    }
}

/// The messages the others sent the fourth replica while they ran a few
/// commands without it: all of the first's, then the second's, then the
/// third's.
fn held_up(cluster: &Cluster) -> Vec<(NodeId, Message)> {
    let mut held = Vec::new();
    for nonce in 1..=3 {
        let mut waited = cluster.put(1, put(nonce, "a", b"1"));
        while poll(&mut waited).is_none() {
            if !pass_by(cluster, &mut held) {
                hurry(cluster);
            }
        }
    }
    cluster.net.flights.lock().clear();
    held.sort_by_key(|(from, _)| *from);
    held
}

/// Hands the fourth replica `mail`, which it expects. Whether that asked for
/// blocks by name meanwhile.
fn asks(cluster: &Cluster, mail: Vec<(NodeId, Message)>) -> bool {
    let replica = cluster.replica(4);
    for one in mail {
        replica.receive_all([replica.foresee([one])]);
    }
    let mut sent = cluster.net.flights.lock();
    sent.drain(..)
        .any(|(_, _, message)| matches!(message, Message::Want(_)))
}

#[test]
fn a_replica_asks_for_what_it_lacks_at_once_if_it_knows_of_nothing_that_waits() {
    let cluster = Cluster::new();
    // The first's blocks refer to the others', which come later.
    let mail = held_up(&cluster);
    for (from, message) in mail {
        cluster.replica(4).receive(from, message);
    }
    assert!(asks(&cluster, Vec::new()));
}

#[test]
fn a_replica_asks_for_no_block_that_came_and_waits_to_be_handed_to_it() {
    let cluster = Cluster::new();
    let mail = held_up(&cluster);
    for _ in &mail {
        cluster.replica(4).expects();
    }
    assert!(!asks(&cluster, mail));
    let abreast = cluster.replica(1).height();
    assert_eq!(cluster.replica(4).height(), abreast, "it lacks nothing");
}

#[test]
fn a_replica_asks_for_a_block_that_was_lost_once_all_that_came_was_handed_to_it() {
    let cluster = Cluster::new();
    let mut mail = held_up(&cluster);
    let shows = |(from, message): &(NodeId, Message)| {
        from.get() == 2 && matches!(message, Message::Lean(_))
    };
    let _lost = mail.remove(mail.iter().position(shows).unwrap());
    let rest = mail.split_off(mail.len().saturating_sub(1));
    for _ in mail.iter().chain(&rest) {
        cluster.replica(4).expects();
    }
    assert!(!asks(&cluster, mail), "one more came");
    assert!(asks(&cluster, rest));
}
