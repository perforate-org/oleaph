//! A replica that the members left out.

use super::*;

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
            let change = leader.change(voters.clone(), BTreeSet::new());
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
