//! Replicas that the members left out, and brought back.

use super::*;

#[test]
fn a_change_of_voters_takes_a_newcomer_in_and_the_leader_out() {
    let mut cluster = Cluster::new();
    cluster.start(node(4));
    // A busy machine may elect another leader meanwhile: ask the new one.
    let mut attempts = 0..ATTEMPTS;
    let (leader, handle) = loop {
        let _before = cluster.commit(b"before");
        let leader = cluster.leader();
        let handle = cluster.handles.lock().unwrap()[&leader].clone();
        let voters = (1..=4).map(node).filter(|id| *id != leader).collect();
        match handle.change(voters, BTreeSet::new()).settle() {
            Some(Outcome::Committed(_)) => break (leader, handle),
            Some(
                Outcome::Lost
                | Outcome::Unknown
                | Outcome::Refused(_)
                | Outcome::Declined(ChangeError::Unsettled),
            ) => assert!(attempts.next().is_some(), "the joint entry commits"),
            other => panic!("the joint entry commits, not {other:?}"),
        }
    };
    // The leader may still lead while the new voters' entry commits.
    let _after = cluster.commit(b"after");
    let mut stepping = 0..ATTEMPTS;
    while matches!(
        handle.propose(b"left".to_vec()).settle(),
        Some(Outcome::Applied(..))
    ) {
        assert!(stepping.next().is_some(), "the former leader stepped down");
    }
    let _later = cluster.commit(b"later");
    assert_ne!(cluster.leader(), leader, "another voter leads");
    // The newcomer among them, unless it led by the time a change went in,
    // after an earlier try took it in. One that an earlier try left out, and
    // this one brought back, drops its log first.
    for id in (1..=4).map(node).filter(|id| *id != leader) {
        assert!(
            cluster.catches_up(id, &[b"before", b"later"]),
            "{id:?} has the whole log"
        );
    }
}

/// A replica the members left out learns so once it asks, stops, and
/// leaves a journal that keeps nothing of its log.
#[test]
fn a_replica_left_out_drops_its_log_and_stops() {
    let mut cluster = Cluster::new();
    let _first = cluster.commit(b"first");
    let mut attempts = 0..ATTEMPTS;
    let gone = loop {
        let _again = cluster.commit(b"again");
        let leader = cluster.leader();
        let gone = after(leader);
        let handle = cluster.handle(leader).unwrap();
        if let Some(Outcome::Committed(_)) = handle.edit(Edit::Leave(gone)).settle() {
            break gone;
        }
        assert!(attempts.next().is_some(), "the change commits");
    };
    let left = cluster.handle(gone).unwrap();
    let mut asking = 0..ATTEMPTS;
    while !left.dropped() {
        assert!(asking.next().is_some(), "it hears that it was left out");
        left.inquire((1..=3).map(node).collect());
        // As long as a write takes, and then it asks again.
        let _later = cluster.commit(b"later");
    }
    assert!(!left.runs(), "it stopped");
    let told = &cluster.machines[&gone].relinquished;
    assert!(told.load(Ordering::SeqCst) > 0, "its machine knew");
    let _gone = cluster.handles.lock().unwrap().remove(&gone);
    let stopped = cluster.nodes.remove(&gone).unwrap().stop();
    assert!(matches!(stopped, Err(Stopped::Dropped)), "{stopped:?}");
    let home = cluster.dir.path().join(gone.get().to_string());
    let (_, kept) = Journal::open(home, Options::default()).unwrap();
    assert_eq!(kept.left(), Left::Now);
    assert!(kept.hard.ended().index() > Index::ZERO, "{kept:?}");
}

/// A replica that never heard that it was left out, and that the members
/// bring back, stops to drop its log, and holds the whole of it once its
/// host starts it anew.
#[test]
fn a_replica_brought_back_untold_starts_anew() {
    let mut cluster = Cluster::new();
    let _first = cluster.commit(b"first");
    let away = after(cluster.leader());
    let untold = cluster.handles.lock().unwrap().remove(&away).unwrap();
    let everyone: BTreeSet<_> = (1..=3).map(node).collect();
    let others: BTreeSet<_> = everyone.iter().copied().filter(|id| *id != away).collect();
    for voters in [others, everyone] {
        let mut attempts = 0..ATTEMPTS;
        loop {
            let _again = cluster.commit(b"again");
            let leader = cluster.handle(cluster.leader()).unwrap();
            // The learner never starts, so the others let go of none of the
            // log from here on, and send it rather than an image.
            let change = leader.change(voters.clone(), BTreeSet::from([node(4)]));
            if let Some(Outcome::Committed(_)) = change.settle() {
                break;
            }
            assert!(attempts.next().is_some(), "the change commits");
        }
    }
    let _back = cluster.handles.lock().unwrap().insert(away, untold.clone());
    let _later = cluster.commit(b"later");
    assert!(cluster.catches_up(away, &[b"first", b"later"]));
    assert!(!untold.runs(), "it did not go on with the log it had");
}
