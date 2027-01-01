//! What a replica tells while its member takes long over something.

use oleaph_consensus::Replicated as _;
use oleaph_crypto::{KeyPurpose, NodeSecret};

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
        assert_eq!(replica.holder(peer.key().key()), Some(node));
        assert_eq!(members.peer(node), Some(peer));
    }
    assert!(!replica.knows(NodeId::new(9)));
    let stranger = NodeSecret::from_seed([99; 32]).public_key(KeyPurpose::Transport);
    assert_eq!(replica.holder(&stranger), None);
    drop(busy);
}
