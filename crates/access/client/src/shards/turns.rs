//! Which node a call on a shard asks next, while it looks for the leader.

use std::collections::BTreeMap;

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;

use crate::remote::Reply;

/// How many turns a node that did not answer sits out, next to one that
/// did: a node that is gone is waited for up to a second each time, and a
/// call that waits for two of them has no time left to ask the others who
/// leads now.
const SITS_OUT: usize = 2;

/// Why a call goes on from the node it asked to another.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Passed {
    /// The node does not lead the shard, and names the leader if it knows
    /// it.
    On(Option<NodeId>),
    /// The node did not answer.
    Over,
}

/// The node that last answered for each shard, or that another named as its
/// leader since: the next call goes there first.
#[derive(Debug, Default)]
pub(crate) struct Leaders(BTreeMap<ShardId, NodeId>);

impl Leaders {
    /// Whom to ask of `shard` first, if anyone is known to lead it.
    pub(crate) fn of(&self, shard: ShardId) -> Option<NodeId> {
        self.0.get(&shard).copied()
    }

    /// `node` answered for `shard`.
    pub(crate) fn answered(&mut self, shard: ShardId, node: NodeId) {
        let _previous = self.0.insert(shard, node);
    }

    /// Learns from `reply`, about `shard`, who leads it, if it names one.
    pub(crate) fn heard(&mut self, shard: ShardId, reply: Reply) -> Reply {
        if let Reply::Discarded(Some(leader)) = reply {
            self.answered(shard, leader);
        }
        reply
    }

    /// Forgets that `node` answered for `shard` last, as it did not answer
    /// now: the next call on the shard would wait for it first.
    pub(crate) fn forget(&mut self, shard: ShardId, node: NodeId) {
        if self.of(shard) == Some(node) {
            let _forgotten = self.0.remove(&shard);
        }
    }
}

/// How many turns each node had that one call asked so far.
#[derive(Debug, Default)]
pub(crate) struct Turns(BTreeMap<NodeId, usize>);

impl Turns {
    /// Notes that `node` had its turn, and why the call goes on from it:
    /// to the leader it named, if any.
    pub(crate) fn pass(&mut self, node: NodeId, passed: Passed) -> Option<NodeId> {
        let (turns, leader) = match passed {
            Passed::On(leader) => (1, leader),
            Passed::Over => (SITS_OUT, None),
        };
        let taken = self.0.entry(node).or_default();
        *taken = taken.saturating_add(turns);
        leader
    }

    /// The one of `nodes` whose turn it is: one that had the fewest, and
    /// of several, `first` if it is among them, or else the first of them.
    pub(crate) fn next(
        &self,
        nodes: impl Iterator<Item = NodeId>,
        first: Option<NodeId>,
    ) -> Option<NodeId> {
        nodes.min_by_key(|node| {
            let taken = self.0.get(node).copied().unwrap_or_default();
            (taken, Some(*node) != first)
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::{Passed, Turns};

    /// Whom a call asks, `tries` times, of four nodes, the third first,
    /// when those `gone` do not answer.
    fn asked(tries: usize, gone: &[u64]) -> Vec<u64> {
        let mut turns = Turns::default();
        let mut asked = Vec::new();
        for _ in 0..tries {
            let nodes = (1..=4).map(NodeId::new);
            let node = turns.next(nodes, Some(NodeId::new(3))).unwrap();
            let is_gone = gone.contains(&node.get());
            let passed = if is_gone {
                Passed::Over
            } else {
                Passed::On(None)
            };
            assert_eq!(turns.pass(node, passed), None, "nobody named");
            asked.push(node.get());
        }
        asked
    }

    #[test]
    fn nodes_that_answer_are_asked_in_turn() {
        assert_eq!(asked(8, &[]), [3, 1, 2, 4, 3, 1, 2, 4]);
    }

    #[test]
    fn one_that_did_not_answer_sits_out_a_round() {
        let rounds = [3, 1, 2, 4, 1, 2, 3, 1, 2, 4, 1, 2];
        assert_eq!(asked(12, &[3, 4]), rounds);
    }

    #[test]
    fn nobody_is_asked_where_there_is_no_node() {
        assert_eq!(Turns::default().next(std::iter::empty(), None), None);
    }
}
