//! What a replica asks for while messages wait to be handed to it.

use super::*;
use crate::vertex::Lean;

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

/// The names that `messages` ask for blocks by.
fn named(messages: &[Message]) -> BTreeSet<BlockId> {
    let mut names = BTreeSet::new();
    for message in messages {
        if let Message::Want(wanted) = message {
            names.extend(wanted);
        }
    }
    names
}

/// What the fourth replica sent since this was asked last.
fn said(cluster: &Cluster) -> Vec<Message> {
    let mut flights = cluster.net.flights.lock();
    flights.drain(..).map(|(_, _, message)| message).collect()
}

/// Hands the fourth replica `mail`, which it expects, and returns what that
/// sent.
fn handed(cluster: &Cluster, mail: Vec<(NodeId, Message)>) -> Vec<Message> {
    let replica = cluster.replica(4);
    for one in mail {
        replica.receive_all([replica.foresee([one])]);
    }
    said(cluster)
}

/// The first or last of `mail` that shows a block of `author`, whichever
/// `picks` picks, taken out of it.
fn lost(
    mail: &mut Vec<(NodeId, Message)>,
    author: u64,
    picks: fn(&[usize]) -> Option<&usize>,
) -> Lean {
    let shows = mail
        .iter()
        .enumerate()
        .filter(|(_, (from, message))| from.get() == author && matches!(message, Message::Lean(_)));
    let places: Vec<usize> = shows.map(|(place, _)| place).collect();
    let (_, message) = mail.remove(*picks(&places).unwrap());
    let Message::Lean(lean) = message else {
        panic!("{message:?} shows no block")
    };
    *lean
}

#[test]
fn a_replica_asks_for_what_it_lacks_at_once_if_it_knows_of_nothing_that_waits() {
    let cluster = Cluster::new();
    // The first's blocks refer to the others', which come later.
    let mail = held_up(&cluster);
    for (from, message) in mail {
        cluster.replica(4).receive(from, message);
    }
    assert!(!named(&said(&cluster)).is_empty());
}

#[test]
fn a_replica_asks_for_no_block_that_came_and_waits_to_be_handed_to_it() {
    let cluster = Cluster::new();
    let mail = held_up(&cluster);
    for _ in &mail {
        cluster.replica(4).expects();
    }
    assert_eq!(named(&handed(&cluster, mail)), BTreeSet::new());
    let abreast = cluster.replica(1).height();
    assert_eq!(cluster.replica(4).height(), abreast, "it lacks nothing");
}

#[test]
fn a_replica_asks_for_a_block_that_was_lost_once_all_that_came_was_handed_to_it() {
    let cluster = Cluster::new();
    let mut mail = held_up(&cluster);
    let first = lost(&mut mail, 2, <[_]>::first);
    let rest = mail.split_off(mail.len().saturating_sub(1));
    for _ in mail.iter().chain(&rest) {
        cluster.replica(4).expects();
    }
    let early = named(&handed(&cluster, mail));
    assert_eq!(early, BTreeSet::new(), "one more came");
    // Those that came and wait for it, it does not ask for.
    let late = named(&handed(&cluster, rest));
    assert_eq!(late, BTreeSet::from([first.header().id()]));
}

#[test]
fn a_replica_asks_an_author_for_its_block_of_a_round_once_all_that_came_was_handed_to_it() {
    let cluster = Cluster::new();
    let mut mail = held_up(&cluster);
    let last = lost(&mut mail, 2, <[_]>::last);
    let round = last.header().round();
    let ask = Message::Round(NodeId::new(2), round);
    let beat = || {
        let _before = cluster.net.clock.fetch_add(16, Ordering::Relaxed);
        cluster.replica(4).beat();
        said(&cluster)
    };
    // The others' blocks of the round come a while after those before.
    let (others, before): (Vec<_>, Vec<_>) = mail.into_iter().partition(
        |(_, message)| matches!(message, Message::Lean(lean) if lean.header().round() == round),
    );
    for _ in before.iter().chain(&others) {
        cluster.replica(4).expects();
    }
    let _before = handed(&cluster, before);
    for _ in 0..2 {
        assert!(!beat().contains(&ask));
    }
    assert!(!handed(&cluster, others).contains(&ask));
    // One more came, which may be the block.
    cluster.replica(4).expects();
    assert!(!beat().contains(&ask));
    // It is not.
    let other = (NodeId::new(3), Message::Awaits);
    assert!(handed(&cluster, vec![other]).contains(&ask));
}
