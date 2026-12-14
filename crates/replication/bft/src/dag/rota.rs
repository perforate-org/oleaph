//! Who leads each slot.

use oleaph_consensus::NodeId;

use super::header::{Round, Slot};
use crate::view::Rank;

/// The leaders of every round: the members in turn, the first leading
/// round 1, with the next behind it where a round has more leaders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rota {
    members: Vec<NodeId>,
    ranks: Rank,
}

impl Rota {
    /// The rota of `members`, in their order, with a leader for each rank
    /// up to `last` in every round.
    #[must_use]
    pub fn new(members: impl IntoIterator<Item = NodeId>, last: Rank) -> Self {
        Self {
            members: members.into_iter().collect(),
            ranks: last,
        }
    }

    /// Whether every round has a slot of `rank`.
    #[must_use]
    pub fn has(&self, rank: Rank) -> bool {
        rank <= self.ranks
    }

    /// The ranks of a round's slots, from the top.
    pub fn ranks(&self) -> impl Iterator<Item = Rank> + '_ {
        Rank::all().filter(|rank| self.has(*rank))
    }

    /// The leader of `slot`: `None` in round 0, which has no leaders, and
    /// for a rank the rounds do not have.
    #[must_use]
    pub fn leader(&self, slot: Slot) -> Option<NodeId> {
        if !self.has(slot.rank()) {
            return None;
        }
        let turn = slot
            .round()
            .before()?
            .get()
            .checked_add(u64::from(slot.rank().get()))?;
        let count = u64::try_from(self.members.len()).ok()?;
        let place = usize::try_from(turn.checked_rem(count)?).ok()?;
        self.members.get(place).copied()
    }

    /// Whether `member` leads a slot of `round`.
    #[must_use]
    pub fn leads(&self, member: NodeId, round: Round) -> bool {
        self.ranks()
            .any(|rank| self.leader(Slot::new(round, rank)) == Some(member))
    }
}
