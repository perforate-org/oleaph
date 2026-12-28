//! Who leads each slot.

use std::num::NonZeroU64;

use oleaph_consensus::{NodeId, Tolerance};

use crate::dag::{Round, Slot};
use crate::view::Rank;

/// How many rounds on end a member is the first of the leaders.
///
/// A slot that its votes do not decide is decided by the first leader block
/// committed three rounds on or later, and by none past a slot undecided
/// itself. A faulty leader can leave its slots so, whenever it leads: three
/// rounds on end that honest members lead are what no such slot reaches
/// past. With a member the first of three rounds on end, some `f + 1` turns
/// hold them, whoever is faulty and however many lead. With a new one each
/// round, every other might be faulty, or, three leading in turn, the one
/// three rounds on always the same (`every_slot_is_decided` in `lean/`).
const TURN: NonZeroU64 = NonZeroU64::new(3).unwrap();

/// The leaders of every round: the members in turn, each the first of the
/// leaders for three rounds on end, the first member from round 1, with
/// the next behind it where a round has more leaders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rota {
    members: Vec<NodeId>,
    ranks: Rank,
    width: Width,
    /// How many rounds on end one is the first of the leaders.
    turn: NonZeroU64,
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
            turn: TURN,
        }
    }

    /// The rota of `members`, in their order, all of whom lead every
    /// round, as many as a round has ranks ([`Rank::COUNT`]): each in turn
    /// at the top.
    #[must_use]
    pub fn of_all(members: impl IntoIterator<Item = NodeId>) -> Self {
        let members: Vec<NodeId> = members.into_iter().collect();
        Self {
            ranks: Rank::below(members.len()),
            members,
            width: Width::All,
            turn: TURN,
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

    /// The same, a new member the first of the leaders each round: for the
    /// tests of what blocks decide, which hold whoever leads.
    #[cfg(test)]
    #[must_use]
    pub(super) const fn changing(mut self) -> Self {
        self.turn = NonZeroU64::MIN;
        self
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
            .checked_div(self.turn.get())?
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
        let round = crate::dag::Round::new(7);
        let leaders: Vec<u64> = four
            .ranks()
            .filter_map(|rank| four.leader(crate::dag::Slot::new(round, rank)))
            .map(NodeId::get)
            .collect();
        assert_eq!(leaders, [3, 4, 1, 2], "round 7 from member 3 on");
        let seven = Rota::of_all(members(7));
        assert_eq!(seven.ranks().count(), 6, "as many as a round has ranks");
        let tolerance = Tolerance::of(7).unwrap();
        let next = seven.of_the_best(members(7), |_| 0, tolerance);
        assert_eq!(next.ranks().count(), 5, "every one of the n - f");
        let one = Rota::new([], Rank::TOP).of_the_best(members(7), |_| 0, tolerance);
        assert_eq!(one.ranks().count(), 1, "one a round stays one");
    }

    #[test]
    fn any_n_less_f_members_have_three_rounds_on_end_led_by_honest_ones() {
        for count in 4..=10_u64 {
            let faults = Tolerance::of(usize::try_from(count).unwrap())
                .unwrap()
                .faults();
            let faults = u64::try_from(faults).unwrap();
            let leading = count - faults;
            let rota = Rota::new((1..=leading).map(NodeId::new), Rank::TOP);
            let top = |round: u64| {
                let slot = crate::dag::Slot::new(crate::dag::Round::new(round), Rank::TOP);
                rota.leader(slot).unwrap().get()
            };
            // Whether of the turns of three rounds from `round` on one has
            // honest leaders alone, with the members of `faulty` faulty.
            let led = |faulty: u64, from: u64| {
                let honest = |round: u64| faulty >> (top(round) - 1) & 1 == 0;
                let mut window = from..from + 3 * (faults + 1);
                window.any(|round| (round..round + 3).all(honest))
            };
            // Whichever as many members as may be faulty are.
            let unled = (0_u64..1 << leading)
                .filter(|set| u64::from(set.count_ones()) == faults)
                .flat_map(|set| (1..=3 * leading).map(move |round| (set, round)))
                .find(|&(set, round)| !led(set, round));
            assert_eq!(unled, None, "of {leading}, the faulty and the round");
        }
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
