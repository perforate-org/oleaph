//! What a replica tells while its member takes long over something.

use oleaph_consensus::Replicated as _;

use super::*;

#[test]
fn its_members_are_told_while_the_member_is_busy() {
    let cluster = Cluster::new();
    // The change says where they are.
    let next = change(&[1, 2, 3, 4]);
    cluster.posted(Tenure::Next);
    renew::made(&cluster, &[1, 2, 3], &next);
    let replica = cluster.replica(1);
    let busy = replica.inner.lock();
    let members = replica.members();
    assert_eq!(members.peers().count(), next.peers().len());
    assert_eq!(members.peers().count(), 4);
    for (node, peer) in members.peers() {
        assert!(members.votes(node), "{node} is of the committee");
        assert!(replica.knows(node));
        for (other, theirs) in members.peers() {
            let same = node == other;
            assert_eq!(replica.lists(node, theirs.key()), same, "{node} {other}");
        }
        assert_eq!(members.peer(node), Some(peer));
    }
    assert!(!replica.knows(NodeId::new(9)));
    drop(busy);
}
