//! Counting the answers to a write on the fast path.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use super::{Appended, Count};

fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
    ids.iter().copied().map(NodeId::new).collect()
}

/// A count of a write the leader appended in term 2 among `voters`, all of
/// whose records it needs of three and four of five, which each of
/// `records` recorded in its term.
fn count(voters: &[u64], records: &[(u64, u64)]) -> Count {
    Count {
        appended: Some(Appended {
            term: 2,
            needed: if voters.len() == 5 { 4 } else { voters.len() },
            voters: nodes(voters),
        }),
        records: records
            .iter()
            .map(|&(node, term)| (NodeId::new(node), term))
            .collect(),
    }
}

#[test]
fn a_write_is_done_once_a_superquorum_recorded_it_in_the_leaders_term() {
    assert!(
        count(&[1, 2, 3], &[(2, 2), (3, 2)]).done(),
        "three of three, the leader's own among them"
    );
    assert!(
        !count(&[1, 2, 3], &[(2, 2)]).done(),
        "two of three are too few"
    );
    assert!(
        !count(&[1, 2, 3], &[(2, 2), (3, 1)]).done(),
        "a record of another term does not count"
    );
    assert!(
        !count(&[1, 2, 3], &[(2, 2), (4, 2)]).done(),
        "nor one of a node that does not vote"
    );
    assert!(
        count(&[1, 2, 3, 4, 5], &[(2, 2), (3, 2), (4, 2)]).done(),
        "four of five"
    );
    assert!(
        !count(&[1, 2, 3, 4, 5], &[(2, 2), (3, 2)]).done(),
        "three of five are too few"
    );
}

#[test]
fn a_write_the_leader_did_not_append_is_not_done() {
    let records = [(2, 2), (3, 2)].map(|(node, term)| (NodeId::new(node), term));
    let unappended = Count {
        appended: None,
        records: records.into_iter().collect(),
    };
    assert!(!unappended.done(), "every witness, but no leader");
}
