//! Who leads each slot.

use oleaph_consensus::{NodeId, Tolerance};

use crate::dag::{Round, Slot};
use crate::view::Rank;

/// The leaders of every round: the members in turn, the first leading
/// round 1, with the next behind it where a round has more leaders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rota {
    members: Vec<NodeId>,
    ranks: Rank,
    width: Width,
}

/// How many leaders a round has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Width {
    /// One for each rank up to this one.
    Ranks(Rank),
    /// Every member of the rota, as many as a round has ranks.
    All,
}

impl Rota {
    /// The rota of `members`, in their order, with a leader for each rank
    /// up to `last` in every round.
    #[must_use]
    pub fn new(members: impl IntoIterator<Item = NodeId>, last: Rank) -> Self {
        Self {
            members: members.into_iter().collect(),
            ranks: last,
            width: Width::Ranks(last),
        }
    }

    /// The rota of `members`, in their order, all of whom lead every
    /// round, as many as a round has ranks ([`Rank::COUNT`]): in turn, a
    /// different one at the top each round.
    #[must_use]
    pub fn of_all(members: impl IntoIterator<Item = NodeId>) -> Self {
        let members: Vec<NodeId> = members.into_iter().collect();
        Self {
            ranks: Rank::below(members.len()),
            members,
            width: Width::All,
        }
    }

    /// The rota of an epoch that leaves out the members that did worst
    /// in the epoch before: the `n - f` of `members` with the highest
    /// `score`, in their order, the earlier of two with one score kept.
    /// Its rounds have as many leaders as this rota's: as many ranks, or
    /// all its members.
    ///
    /// The scores are of what the epoch before committed, the same at
    /// every member, so that all hold one rota: whether a block is sound
    /// depends on who leads the round before it, and the rota does not
    /// change within an epoch.
    #[must_use]
    pub fn of_the_best(
        &self,
        members: impl IntoIterator<Item = NodeId>,
        score: impl Fn(NodeId) -> u64,
        tolerance: Tolerance,
    ) -> Self {
        let members: Vec<NodeId> = members.into_iter().collect();
        let seats = members.len().saturating_sub(tolerance.faults());
        let mut order: Vec<(usize, NodeId)> = members.iter().copied().enumerate().collect();
        order.sort_by_key(|(place, member)| (core::cmp::Reverse(score(*member)), *place));
        order.truncate(seats);
        order.sort_by_key(|(place, _)| *place);
        let best = order.into_iter().map(|(_, member)| member);
        match self.width {
            Width::Ranks(last) => Self::new(best, last),
            Width::All => Self::of_all(best),
        }
    }

    /// The members that lead, in their order.
    pub fn members(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.members.iter().copied()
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

#[cfg(test)]
mod tests {
    use oleaph_consensus::{NodeId, Tolerance};
    use proptest::prelude::*;

    use super::Rota;
    use crate::view::Rank;

    fn best(scores: &[u64]) -> Vec<u64> {
        let members = (1..=scores.len()).filter_map(|member| u64::try_from(member).ok());
        let score = |member: NodeId| {
            usize::try_from(member.get())
                .ok()
                .and_then(|place| place.checked_sub(1))
                .and_then(|place| scores.get(place))
                .copied()
                .unwrap_or(0)
        };
        Tolerance::of(scores.len())
            .map(|tolerance| {
                Rota::new([], Rank::TOP)
                    .of_the_best(members.map(NodeId::new), score, tolerance)
                    .members()
                    .map(NodeId::get)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn the_worst_f_members_do_not_lead() {
        assert_eq!(best(&[5, 0, 5, 5]), [1, 3, 4]);
        assert_eq!(best(&[1, 9, 3, 2, 8, 0, 7]), [2, 3, 4, 5, 7]);
    }

    #[test]
    fn a_rota_of_all_has_every_member_lead_each_round_and_keeps_to_that() {
        let members = |count: u64| (1..=count).map(NodeId::new);
        let four = Rota::of_all(members(4));
        let round = crate::dag::Round::new(3);
        let leaders: Vec<u64> = four
            .ranks()
            .filter_map(|rank| four.leader(crate::dag::Slot::new(round, rank)))
            .map(NodeId::get)
            .collect();
        assert_eq!(leaders, [3, 4, 1, 2], "round 3 from member 3 on");
        let seven = Rota::of_all(members(7));
        assert_eq!(seven.ranks().count(), 6, "as many as a round has ranks");
        let tolerance = Tolerance::of(7).unwrap();
        let next = seven.of_the_best(members(7), |_| 0, tolerance);
        assert_eq!(next.ranks().count(), 5, "every one of the n - f");
        let one = Rota::new([], Rank::TOP).of_the_best(members(7), |_| 0, tolerance);
        assert_eq!(one.ranks().count(), 1, "one a round stays one");
    }

    #[test]
    fn of_members_with_one_score_the_earlier_lead() {
        assert_eq!(best(&[4, 4, 4, 4]), [1, 2, 3]);
        assert_eq!(best(&[0, 4, 0, 4]), [1, 2, 4]);
    }

    proptest! {
        #[test]
        fn the_members_left_out_score_no_higher_than_those_that_lead(
            scores in proptest::collection::vec(0_u64..6, 4..11),
        ) {
            let leading = best(&scores);
            let tolerance = Tolerance::of(scores.len());
            let faults = tolerance.map_or(0, Tolerance::faults);
            prop_assert_eq!(leading.len().saturating_add(faults), scores.len());
            prop_assert!(leading.is_sorted());
            let of = |member: u64| {
                usize::try_from(member)
                    .ok()
                    .and_then(|place| place.checked_sub(1))
                    .and_then(|place| scores.get(place))
                    .copied()
            };
            let least = leading.iter().filter_map(|member| of(*member)).min();
            for member in (1..=scores.len()).filter_map(|member| u64::try_from(member).ok()) {
                if !leading.contains(&member) {
                    prop_assert!(of(member) <= least);
                }
            }
        }
    }
}
