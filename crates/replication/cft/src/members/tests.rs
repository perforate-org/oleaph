//! Quorums, changes and the binary form of members.

use std::collections::BTreeSet;

use proptest::prelude::*;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use super::{Edit, Members, Part, recovers, superquorum};
use crate::position::Index;

fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
    ids.iter().copied().map(NodeId::new).collect()
}

/// From the voters 1, 2 and 3 to 2, 3 and 4.
fn joint() -> Members {
    Members::new(nodes(&[1, 2, 3]), BTreeSet::new()).towards(nodes(&[2, 3, 4]), nodes(&[5]))
}

#[test]
fn a_quorum_is_a_majority() {
    let members = Members::new(nodes(&[1, 2, 3]), nodes(&[4]));
    assert!(members.quorum(&nodes(&[1, 3])), "two of three");
    assert!(!members.quorum(&nodes(&[1, 4])), "a learner does not count");
    assert!(!members.quorum(&nodes(&[2])), "one of three");
}

#[test]
fn a_joint_quorum_is_a_majority_of_both() {
    let members = joint();
    assert!(members.is_joint(), "the voters change");
    assert!(
        members.quorum(&nodes(&[1, 2, 4])),
        "1, 2 of the old; 2, 4 of the new"
    );
    assert!(!members.quorum(&nodes(&[3, 4])), "one of the old");
    assert!(!members.quorum(&nodes(&[1, 2])), "one of the new");
}

#[test]
fn nobody_is_a_quorum_of_no_voters() {
    let members = Members::new(BTreeSet::new(), BTreeSet::new());
    assert!(!members.quorum(&nodes(&[1])), "no majority of nothing");
    assert_eq!(
        members.agreed(|_| Index::new(9)),
        Index::ZERO,
        "nothing agreed"
    );
}

#[test]
fn agreement_is_the_least_of_both_majorities() {
    let members = joint();
    // The old voters agree on 7 (1 and 2 hold it), the new on 5 (2, 3 and
    // 4 hold it; 3 and 4 hold 5).
    let held = |node: NodeId| Index::new([0, 9, 7, 5, 5, 99][usize::try_from(node.get()).unwrap()]);
    assert_eq!(members.agreed(held), Index::new(5), "the new voters lag");
    let even = Members::new(nodes(&[1, 2, 3, 4]), BTreeSet::new());
    assert_eq!(even.agreed(held), Index::new(5), "three of four hold 5");
}

#[test]
fn a_change_goes_through_a_joint_entry_and_leaves_it() {
    let members = joint();
    assert_eq!(members.old_voters(), &nodes(&[1, 2, 3]), "the old voters");
    assert_eq!(members.new_voters(), &nodes(&[2, 3, 4]), "the new voters");
    assert_eq!(members.learners(), &nodes(&[5]), "the learners");
    assert!(
        members.votes(NodeId::new(1)) && members.votes(NodeId::new(4)),
        "both vote"
    );
    assert!(!members.votes(NodeId::new(5)), "a learner does not");
    assert!(
        members.includes(NodeId::new(1)) && members.includes(NodeId::new(5)),
        "a voter and a learner are members"
    );
    assert!(!members.includes(NodeId::new(6)), "a stranger is not");
    assert_eq!(members.everyone(), nodes(&[1, 2, 3, 4, 5]), "everyone");
    assert_eq!(
        members.voters().collect::<Vec<_>>(),
        vec![
            NodeId::new(1),
            NodeId::new(2),
            NodeId::new(3),
            NodeId::new(4)
        ],
        "each voter once"
    );
    let left = members.left();
    assert!(!left.is_joint(), "the change is over");
    assert_eq!(
        left,
        Members::new(nodes(&[2, 3, 4]), nodes(&[5])),
        "the new members"
    );
}

#[test]
fn a_learner_that_votes_is_a_voter() {
    let members = Members::new(nodes(&[1, 2]), nodes(&[2, 3]));
    assert_eq!(members.learners(), &nodes(&[3]), "2 votes");
    let joint = members.towards(nodes(&[3]), nodes(&[1, 3]));
    assert_eq!(joint.learners(), &nodes(&[1]), "3 votes");
    let same = members.towards(nodes(&[1, 2]), nodes(&[4]));
    assert!(!same.is_joint(), "the voters stay");
    assert_eq!(same.learners(), &nodes(&[4]), "the learners change");
}

#[test]
fn an_edit_changes_one_member_of_the_members_a_change_leaves() {
    let members = Members::new(nodes(&[1, 2, 3]), nodes(&[4]));
    assert_eq!(
        members.edited(Edit::Learn(NodeId::new(5))),
        (nodes(&[1, 2, 3]), nodes(&[4, 5]))
    );
    assert_eq!(
        members.edited(Edit::Vote(NodeId::new(4))),
        (nodes(&[1, 2, 3, 4]), nodes(&[]))
    );
    assert_eq!(
        members.edited(Edit::Leave(NodeId::new(4))),
        (nodes(&[1, 2, 3]), nodes(&[]))
    );
    assert_eq!(
        members.edited(Edit::Leave(NodeId::new(2))),
        (nodes(&[1, 3]), nodes(&[4]))
    );
    let (gone, by) = (NodeId::new(2), NodeId::new(4));
    assert_eq!(
        members.edited(Edit::Replace { gone, by }),
        (nodes(&[1, 3, 4]), nodes(&[]))
    );
    assert_eq!(
        members.edited(Edit::Replace { gone: by, by: gone }),
        (nodes(&[1, 2, 3]), nodes(&[])),
        "a learner may leave for a voter, which votes on"
    );
    // Under way from 1, 2, 3 to 2, 3, 4: an edit starts from 2, 3, 4.
    assert_eq!(
        joint().edited(Edit::Leave(NodeId::new(3))),
        (nodes(&[2, 4]), nodes(&[5]))
    );
}

#[test]
fn a_node_votes_before_or_after_a_change_learns_or_is_a_stranger() {
    let members = joint();
    assert_eq!(members.part(NodeId::new(1)), Part::Voter, "an old voter");
    assert_eq!(members.part(NodeId::new(4)), Part::Voter, "a new voter");
    assert_eq!(members.part(NodeId::new(5)), Part::Learner);
    assert_eq!(members.part(NodeId::new(6)), Part::Stranger);
}

fn members() -> impl Strategy<Value = Members> {
    let set = || prop::collection::btree_set(any::<u64>().prop_map(NodeId::new), 0..5);
    (set(), set(), set()).prop_map(|(old, new, learners)| Members { old, new, learners })
}

proptest! {
    #[test]
    fn members_round_trip(members in members()) {
        let mut bytes = Vec::new();
        members.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        prop_assert_eq!(Members::decode(&mut reader).unwrap(), members);
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn cut_members_do_not_decode(members in members(), cut in any::<prop::sample::Index>()) {
        let mut bytes = Vec::new();
        members.encode(&mut bytes).unwrap();
        bytes.truncate(cut.index(bytes.len()));
        prop_assert_eq!(Members::decode(&mut Reader::new(&bytes)), Err(DecodeError::Truncated));
    }
}

#[test]
fn the_fast_paths_thresholds_follow_the_faults_tolerated() {
    let thresholds: Vec<(usize, usize)> = (1..=7)
        .map(|voters| (superquorum(voters), recovers(voters)))
        .collect();
    assert_eq!(
        thresholds,
        [(1, 1), (1, 1), (3, 2), (3, 2), (4, 2), (4, 2), (6, 3)]
    );
}

#[test]
fn a_write_is_taken_back_from_either_group_of_a_joint_change() {
    let members = joint();
    assert!(members.takes_back(&nodes(&[1, 2])), "two of the old");
    assert!(members.takes_back(&nodes(&[3, 4])), "two of the new");
    assert!(
        !members.takes_back(&nodes(&[1, 4, 5])),
        "one of each, and a learner"
    );
    assert!(!Members::none().takes_back(&nodes(&[1])), "nobody votes");
}
