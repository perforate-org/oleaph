//! Whom a replica asks for an image: the leader, and the other members that
//! took an image of the same state.
//!
//! Replicas take their images where the leader says, so what one holds of an
//! image another holds too. The replica spreads what it asks for over the others,
//! by how much each still owes it: the leader has the writes to see to. It asks
//! that for one span at a time all the same, which keeps its image and the log
//! after it while it is asked, and for all if no other has the image.

use std::collections::BTreeMap;

use crate::position::Time;
use oleaph_consensus::NodeId;

/// How long a replica does not ask a member that did not have the image, or
/// did not answer.
const AWAY: u64 = 10_000;

/// The members that may hold an image.
pub(crate) struct Sources {
    leader: NodeId,
    /// The others, each with until when it is not asked.
    others: BTreeMap<NodeId, Option<Time>>,
}

impl Sources {
    /// `leader`, and `others` that may hold its image.
    pub(crate) fn new(leader: NodeId, others: impl IntoIterator<Item = NodeId>) -> Self {
        let others = others.into_iter().filter(|other| *other != leader);
        Self {
            leader,
            others: others.map(|other| (other, None)).collect(),
        }
    }

    /// The leader, who offers the image.
    pub(super) const fn leader(&self) -> NodeId {
        self.leader
    }

    /// These, as `before` knows those of them that it had.
    pub(super) fn knowing(mut self, before: &Self) -> Self {
        for (other, away) in &mut self.others {
            *away = before.others.get(other).copied().flatten();
        }
        self
    }

    /// `node` did not have the image at `now`, or did not answer. The leader is
    /// asked all the same: nobody else has to hold it.
    pub(super) fn lacks(&mut self, node: NodeId, now: Time) {
        if let Some(away) = self.others.get_mut(&node) {
            *away = Some(now.after(AWAY));
        }
    }

    /// Whom to ask next at `now`, where `owes` says how many asks each has yet
    /// to answer.
    pub(super) fn next(&self, owes: impl Fn(NodeId) -> usize, now: Time) -> NodeId {
        if owes(self.leader) == 0 {
            return self.leader;
        }
        let here = self.others.iter();
        let here = here.filter(|(_, away)| away.is_none_or(|until| now >= until));
        let least = here.min_by_key(|(other, _)| owes(**other));
        least.map_or(self.leader, |(other, _)| *other)
    }
}

#[cfg(test)]
mod tests {
    use super::{AWAY, Sources};
    use crate::position::Time;
    use oleaph_consensus::NodeId;

    const NOW: Time = Time::from_millis(1000);

    /// Whom `sources` has asked for eight spans, that nobody answers.
    fn asked(sources: &Sources, now: Time) -> Vec<u64> {
        let mut asked: Vec<NodeId> = Vec::new();
        for _ in 0..8 {
            let owes = |node| asked.iter().filter(|other| **other == node).count();
            let next = sources.next(owes, now);
            asked.push(next);
        }
        asked.into_iter().map(NodeId::get).collect()
    }

    #[test]
    fn the_leader_has_one_and_the_others_the_rest() {
        let [one, two, three] = [1, 2, 3].map(NodeId::new);
        assert_eq!(asked(&Sources::new(one, [one]), NOW), [1; 8]);
        let both = Sources::new(one, [one, two]);
        assert_eq!(asked(&both, NOW), [1, 2, 2, 2, 2, 2, 2, 2]);
        let all = Sources::new(one, [two, three]);
        assert_eq!(asked(&all, NOW), [1, 2, 3, 2, 3, 2, 3, 2]);
    }

    #[test]
    fn a_member_without_the_image_is_not_asked_for_a_while() {
        let [one, two, three] = [1, 2, 3].map(NodeId::new);
        let mut sources = Sources::new(one, [two, three]);
        sources.lacks(two, NOW);
        sources.lacks(one, NOW);
        let sources = Sources::new(one, [two, three]).knowing(&sources);
        let soon = NOW.after(AWAY - 1);
        assert_eq!(asked(&sources, soon), [1, 3, 3, 3, 3, 3, 3, 3]);
        assert!(asked(&sources, NOW.after(AWAY)).contains(&2));
    }
}
