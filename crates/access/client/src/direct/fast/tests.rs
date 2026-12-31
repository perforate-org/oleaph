//! Counting the answers to a write on the fast path.

use oleaph_consensus::NodeId;

use super::{Appended, Count, Record};

/// The incarnation the leader heard from each witness in.
const HEARD: u64 = 7;

/// A count of a write the leader appended in term 2, of which it needs the
/// records of both of two `witnesses` and of three of four, and which each of
/// `records` recorded in its term and incarnation.
fn count(witnesses: &[u64], records: &[(u64, u64, u64)]) -> Count {
    Count {
        appended: Some(Appended {
            term: 2,
            needed: if witnesses.len() == 4 {
                3
            } else {
                witnesses.len()
            },
            witnesses: witnesses
                .iter()
                .map(|&node| (NodeId::new(node), HEARD))
                .collect(),
        }),
        records: records
            .iter()
            .map(|&(node, term, incarnation)| (NodeId::new(node), Record { term, incarnation }))
            .collect(),
    }
}

#[test]
fn a_write_is_done_once_a_superquorum_recorded_it_in_the_leaders_term() {
    assert!(
        count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD)]).done(),
        "three of three with the leader"
    );
    assert!(
        !count(&[2, 3], &[(2, 2, HEARD)]).done(),
        "two of three are too few"
    );
    assert!(
        !count(&[2, 3], &[(2, 2, HEARD), (3, 1, HEARD)]).done(),
        "a record of another term does not count"
    );
    assert!(
        !count(&[2, 3], &[(2, 2, HEARD), (4, 2, HEARD)]).done(),
        "nor one of a node that the leader does not name"
    );
    assert!(
        count(
            &[2, 3, 4, 5],
            &[(2, 2, HEARD), (3, 2, HEARD), (4, 2, HEARD)]
        )
        .done(),
        "four of five"
    );
    assert!(
        !count(&[2, 3, 4, 5], &[(2, 2, HEARD), (3, 2, HEARD)]).done(),
        "three of five are too few"
    );
    assert!(count(&[], &[]).done(), "a leader that votes alone");
}

#[test]
fn a_record_of_a_witness_that_lost_its_disk_since_does_not_count() {
    assert!(
        !count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD - 1)]).done(),
        "it told of the record before the leader heard from it again"
    );
    assert!(
        !count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD + 1)]).done(),
        "the leader does not know that it came back"
    );
}

#[test]
fn a_write_the_leader_did_not_append_is_not_done() {
    let unappended = Count {
        appended: None,
        ..count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD)])
    };
    assert!(!unappended.done(), "every witness, but no leader");
}
