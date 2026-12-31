//! The fast path through running replicas: witnesses answer once their
//! disks hold the record, the leader appends at once, and a restart keeps
//! the records.

use crate::core::Witnessed;
use crate::log::{Fast, FastId};

use super::{Cluster, Outcome, node};

fn write(seq: u64, key: &[u8]) -> Fast {
    Fast::new(FastId::new(1, seq), [key.to_vec()], key.to_vec())
}

#[test]
fn a_write_on_the_fast_path_is_witnessed_appended_and_applied() {
    let mut cluster = Cluster::new();
    let first = cluster.commit(b"first");
    let leader = cluster.leader();
    let handles = cluster.handles.lock().unwrap().clone();
    // On a busy machine the others may have it on their disks first, or be
    // late to tell the leader that they hold its log.
    let keys = (0..100).map(|seq| (2 * seq + 1, [b'k', seq]));
    let (seq, key, at, named) = keys
        .map(|(seq, key)| (u64::from(seq), key))
        .find_map(
            |(seq, key)| match handles[&leader].accept(write(seq, &key), first).settle() {
                Some(Outcome::Held(at, named)) => Some((seq, key, at, named)),
                Some(Outcome::Applied(..)) => None,
                outcome => panic!("{outcome:?}"),
            },
        )
        .expect("the leader answers before the others hold it");
    assert_eq!(named.needed(), 2, "both others, with itself");
    for (id, handle) in &handles {
        let witnessed = handle.witness(write(seq, &key)).settle();
        if *id == leader {
            assert_eq!(witnessed, Some(Witnessed::Leads));
        } else {
            assert_eq!(
                witnessed,
                Some(Witnessed::Recorded {
                    term: at.term(),
                    incarnation: named.voters()[id],
                }),
                "in the leader's term, and the incarnation it names"
            );
        }
    }
    for id in 1..=3 {
        assert!(cluster.applies(node(id), &key), "n{id} applied it");
    }
    // A witness that restarts takes its record back from its journal, and
    // forgets it again once it commits the write again.
    let other = (1..=3).map(node).find(|id| *id != leader).unwrap();
    let _committed = cluster.commit(b"after");
    assert!(cluster.applies(other, b"after"));
    cluster.stop(other);
    cluster.start(other);
    let handle = cluster.handles.lock().unwrap()[&other].clone();
    match handle.witness(write(seq + 1, &key)).settle() {
        Some(Witnessed::Recorded { .. }) => return,
        Some(Witnessed::Clashes(id)) => {
            assert_eq!(id, FastId::new(1, seq), "only the first write's record");
        }
        outcome => panic!("a write of the same key came to {outcome:?}"),
    }
    // Once it applies a later write, it learned that the first committed.
    let _later = cluster.commit(b"later");
    assert!(cluster.applies(other, b"later"), "it caught up");
    assert!(
        matches!(
            handle.witness(write(seq + 1, &key)).settle(),
            Some(Witnessed::Recorded { .. })
        ),
        "and forgot the first write's record"
    );
}

#[test]
fn a_witness_keeps_its_record_across_a_restart() {
    let mut cluster = Cluster::new();
    let _first = cluster.commit(b"first");
    let leader = cluster.leader();
    let other = (1..=3).map(node).find(|id| *id != leader).unwrap();
    let before = cluster.handles.lock().unwrap()[&other].clone();
    let Some(Witnessed::Recorded { .. }) = before.witness(write(1, b"k")).settle() else {
        panic!("recorded");
    };
    cluster.stop(other);
    cluster.start(other);
    let after = cluster.handles.lock().unwrap()[&other].clone();
    assert_eq!(
        after.witness(write(2, b"k")).settle(),
        Some(Witnessed::Clashes(FastId::new(1, 1))),
        "its journal held the record"
    );
}

#[test]
fn a_leader_answers_a_write_its_machine_holds_once_applied_not_appended() {
    let cluster = Cluster::new();
    let first = cluster.commit(b"first");
    let leader = cluster.leader();
    let handle = cluster.handles.lock().unwrap()[&leader].clone();
    let held = Fast::new(FastId::new(1, super::HELD), [b"k".to_vec()], b"k".to_vec());
    let outcome = handle.accept(held, first).settle();
    assert!(
        matches!(outcome, Some(Outcome::Applied(..))),
        "it may be withheld, which its machine tells: {outcome:?}"
    );
}
