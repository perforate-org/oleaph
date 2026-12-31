//! Which node answered for a shard last.

use std::collections::BTreeMap;

use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::ShardId;

use crate::remote::Reply;

/// The nodes that answered for the shards.
#[derive(Debug, Default)]
pub(super) struct Leaders {
    /// The one that last answered for each shard.
    of: BTreeMap<ShardId, NodeId>,
    /// The one that answered last, for whichever shard.
    last: Option<NodeId>,
}

impl Leaders {
    /// The node that last answered for `shard`, unless it was forgotten.
    pub(super) fn of(&self, shard: ShardId) -> Option<NodeId> {
        self.of.get(&shard).copied()
    }

    /// `node` answered for `shard`.
    pub(super) fn answered(&mut self, shard: ShardId, node: NodeId) {
        let _previous: Option<NodeId> = self.of.insert(shard, node);
        self.last = Some(node);
    }

    /// Learns from `reply`, about `shard`, who leads it, if it names one.
    pub(super) fn heard(&mut self, shard: ShardId, reply: Reply) -> Reply {
        if let Reply::Discarded(Some(leader)) = reply {
            let _previous: Option<NodeId> = self.of.insert(shard, leader);
        }
        reply
    }

    /// Forgets that `node` answered for `shard`, if it did last.
    pub(super) fn forget(&mut self, shard: ShardId, node: NodeId) {
        if self.of(shard) == Some(node) {
            let _forgotten: Option<NodeId> = self.of.remove(&shard);
        }
    }

    /// `peers` in the order to ask them where the shards are: the one that
    /// answered last comes first. If it is asked since a shard split, that one
    /// applied the split; another may not have yet.
    pub(super) fn first(&self, peers: &BTreeMap<NodeId, Peer>) -> Vec<(NodeId, Peer)> {
        let mut peers: Vec<_> = peers.iter().map(|(id, peer)| (*id, peer.clone())).collect();
        peers.sort_by_key(|(id, _)| Some(*id) != self.last);
        peers
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_shard::ShardId;

    use super::Leaders;
    use crate::remote::Reply;

    #[test]
    fn the_one_that_answered_last_is_asked_first() {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]).verifying_key();
        let peer = Peer::new("127.0.0.1:1".parse().unwrap(), key);
        let peers: BTreeMap<_, _> = (1..=3).map(|id| (NodeId::new(id), peer.clone())).collect();
        let order = |leaders: &Leaders| -> Vec<u64> {
            let first = leaders.first(&peers).into_iter();
            first.map(|(id, _)| id.get()).collect()
        };
        let (one, other) = (ShardId::new(1), ShardId::new(2));
        let mut leaders = Leaders::default();
        assert_eq!(order(&leaders), [1, 2, 3], "none answered");
        leaders.answered(one, NodeId::new(2));
        leaders.answered(other, NodeId::new(3));
        assert_eq!(order(&leaders), [3, 1, 2]);
        assert_eq!(leaders.of(one), Some(NodeId::new(2)));
        leaders.forget(one, NodeId::new(3));
        assert_eq!(leaders.of(one), Some(NodeId::new(2)), "it was another");
        leaders.forget(one, NodeId::new(2));
        assert_eq!(leaders.of(one), None);
        assert_eq!(leaders.of(other), Some(NodeId::new(3)));
    }

    #[test]
    fn one_that_another_names_is_asked_next_and_did_not_answer_yet() {
        let shard = ShardId::new(1);
        let mut leaders = Leaders::default();
        let named = Reply::Discarded(Some(NodeId::new(2)));
        assert_eq!(leaders.heard(shard, named.clone()), named);
        assert_eq!(leaders.of(shard), Some(NodeId::new(2)));
        let unnamed = leaders.heard(shard, Reply::Discarded(None));
        assert_eq!(unnamed, Reply::Discarded(None));
        assert_eq!(leaders.of(shard), Some(NodeId::new(2)), "none was named");
        assert_eq!(leaders.last, None);
    }
}
