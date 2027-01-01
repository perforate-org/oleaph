//! Which nodes may stop while every shard goes on, as the nodes tell
//! together.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;

use super::fare::{Fare, Kept};

/// Who keeps each shard going.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Quorums(BTreeMap<ShardId, Kept>);

impl Quorums {
    /// As `fares` tell, by the node. One that does not tell how it fares keeps
    /// nothing going: while nobody writes, its leaders still think that it lacks
    /// no entry.
    pub(crate) fn of<'fares>(fares: impl IntoIterator<Item = (NodeId, &'fares Fare)>) -> Self {
        let mut told = BTreeSet::new();
        let mut quorums = Self::default();
        for (node, fare) in fares {
            let _new: bool = told.insert(node);
            fare.kept(node).for_each(|kept| quorums.hear(kept));
        }
        quorums.among(&told);
        quorums
    }

    /// Only those that `told` how they fare keep up.
    fn among(&mut self, told: &BTreeSet<NodeId>) {
        for kept in self.0.values_mut() {
            kept.abreast.retain(|node| told.contains(node));
        }
    }

    /// Another node tells `kept`.
    fn hear(&mut self, kept: Kept) {
        match self.0.entry(kept.shard) {
            Entry::Vacant(unheard) => {
                let _first: &mut Kept = unheard.insert(kept);
            }
            Entry::Occupied(mut heard) => {
                let heard = heard.get_mut();
                if kept.round > heard.round {
                    *heard = kept;
                } else if kept.round == heard.round {
                    heard.needs = heard.needs.max(kept.needs);
                    heard.voters.extend(kept.voters);
                    heard.abreast.extend(kept.abreast);
                }
            }
        }
    }

    /// The shards that would wait if `node` stopped: too few of the others that
    /// vote are known to keep up.
    pub(crate) fn without(&self, node: NodeId) -> BTreeSet<ShardId> {
        let waits = |kept: &&Kept| {
            let others = kept.abreast.iter().filter(|other| **other != node);
            kept.voters.contains(&node) && others.count() < kept.needs
        };
        let waiting = self.0.values().filter(waits);
        waiting.map(|kept| kept.shard).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
        ids.iter().copied().map(NodeId::new).collect()
    }

    /// What one tells of shard 4 in `round`, where nodes 1 to 3 vote and two
    /// of them are enough.
    fn told(round: u64, abreast: &[u64]) -> Kept {
        Kept {
            shard: ShardId::new(4),
            round,
            voters: nodes(&[1, 2, 3]),
            needs: 2,
            abreast: nodes(abreast),
        }
    }

    /// Which of the nodes 1 to 4 may stop, after `all` were told.
    fn may(all: &[Kept]) -> BTreeSet<NodeId> {
        let mut quorums = Quorums::default();
        for kept in all {
            quorums.hear(kept.clone());
        }
        let free = |node: &NodeId| quorums.without(*node).is_empty();
        nodes(&[1, 2, 3, 4]).into_iter().filter(free).collect()
    }

    #[test]
    fn a_node_may_stop_if_enough_others_keep_up() {
        assert_eq!(may(&[told(1, &[1, 2, 3])]), nodes(&[1, 2, 3, 4]));
        // The third is behind already, so the others are needed.
        assert_eq!(may(&[told(1, &[1, 2])]), nodes(&[3, 4]));
        assert_eq!(may(&[told(1, &[])]), nodes(&[4]), "nobody leads");
    }

    #[test]
    fn a_node_that_tells_nothing_keeps_nothing_going() {
        let mut quorums = Quorums::default();
        quorums.hear(told(1, &[1, 2, 3]));
        quorums.among(&nodes(&[1, 2]));
        assert!(!quorums.without(NodeId::new(1)).is_empty());
        assert!(quorums.without(NodeId::new(3)).is_empty());
    }

    #[test]
    fn what_was_told_last_counts() {
        let all = nodes(&[1, 2, 3, 4]);
        // Followers know nothing of the others.
        assert_eq!(may(&[told(2, &[]), told(2, &[1, 2, 3])]), all);
        // Members of a committee each tell of themselves.
        assert_eq!(may(&[told(2, &[1]), told(2, &[2]), told(2, &[3])]), all);
        // One that led before does not know that it does not any more.
        let none = nodes(&[4]);
        assert_eq!(may(&[told(1, &[1, 2, 3]), told(2, &[])]), none);
        assert_eq!(may(&[told(2, &[]), told(1, &[1, 2, 3])]), none);
    }
}
