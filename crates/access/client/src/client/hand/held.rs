//! Which members may hold a write that did not settle yet, and when it is
//! handed to one more.
//!
//! A member that holds a write may only be slow, and handing it to more adds
//! to the load that slows it down. So that happens ever more seldom, and
//! only as the client's [`Budget`](super::Budget) lets it. A write that no
//! member holds any more is another matter: nothing settles it before it
//! expires, and it keeps later writes waiting until then, as only so many
//! are under way at once. It goes to the next member at once, at no cost.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

/// How many rounds of asking after a write pass before it is handed to one
/// member more: by then some two seconds passed, as a member that stands
/// still for a while leaves the blocks it made too old to commit, and the
/// writes in them settle only by way of another.
const FIRST: u128 = 2;

/// The members that may hold a write, and when it goes to one more.
#[derive(Debug)]
pub(super) struct Held {
    by: BTreeSet<NodeId>,
    /// How many members it was handed to after the first.
    more: usize,
    /// The round none held it before, and it was handed to one.
    since: u128,
    /// The round from which on it goes to one more, though some hold it.
    next: u128,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            by: BTreeSet::new(),
            more: 0,
            since: 0,
            next: FIRST,
        }
    }
}

impl Held {
    /// The write was handed to `members`, which may hold it from now on.
    pub(super) fn handed(&mut self, members: impl IntoIterator<Item = NodeId>) {
        self.by.extend(members);
    }

    /// `member` could not be reached, or its connection broke: it does not
    /// hold the write, or stopped with it.
    pub(super) fn lost(&mut self, member: NodeId) {
        let _held = self.by.remove(&member);
    }

    /// How many turns after its first the write is to be handed to a member
    /// in the `round`-th round of asking after it, if it is.
    ///
    /// Where none of those it was handed to holds it still, for one that is
    /// `away` does not, it is. Where one may, it is in rounds 2, 4, 8 and so
    /// on, if `spend` allows, and else in the first round after that does.
    pub(super) fn again(
        &mut self,
        round: u128,
        away: impl Fn(NodeId) -> bool,
        spend: impl FnOnce() -> bool,
    ) -> Option<usize> {
        self.by.retain(|member| !away(*member));
        if self.by.is_empty() {
            self.since = round;
            self.next = round.saturating_add(FIRST);
        } else if round >= self.next && spend() {
            // As long again as it has been held.
            let held = round.saturating_sub(self.since);
            self.next = round.saturating_add(held);
        } else {
            return None;
        }
        self.more = self.more.saturating_add(1);
        Some(self.more)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Held;

    const ONE: NodeId = NodeId::new(1);
    const TWO: NodeId = NodeId::new(2);

    /// The rounds of `rounds` in which `held` goes to one more member, and
    /// how many it went to then: `spends` says in which it may.
    fn again(
        held: &mut Held,
        rounds: std::ops::Range<u128>,
        spends: impl Fn(u128) -> bool,
    ) -> Vec<(u128, usize)> {
        rounds
            .filter_map(|round| Some((round, held.again(round, |_| false, || spends(round))?)))
            .collect()
    }

    #[test]
    fn a_write_that_is_held_goes_to_more_members_ever_more_seldom() {
        let mut held = Held::default();
        held.handed([ONE]);
        let rounds = again(&mut held, 0..20, |_| true);
        assert_eq!(rounds, [(2, 1), (4, 2), (8, 3), (16, 4)]);
    }

    #[test]
    fn a_hand_that_was_due_waits_for_the_budget() {
        let mut held = Held::default();
        held.handed([ONE]);
        let rounds = again(&mut held, 0..20, |round| round >= 7);
        assert_eq!(rounds, [(7, 1), (14, 2)]);
    }

    #[test]
    fn a_write_none_holds_goes_to_the_next_at_once_and_at_no_cost() {
        let mut held = Held::default();
        assert_eq!(held.again(0, |_| false, || false), Some(1), "none took it");
        held.handed([ONE]);
        assert_eq!(held.again(1, |_| false, || false), None, "one took it");
        held.handed([TWO]);
        assert_eq!(held.again(5, |id| id == ONE, || false), None, "two has it");
        held.lost(TWO);
        assert_eq!(held.again(6, |_| false, || false), Some(2), "one went away");
        held.handed([TWO]);
        // Those rounds count from when one took it again.
        assert_eq!(
            again(&mut held, 7..20, |_| true),
            [(8, 3), (10, 4), (14, 5)]
        );
    }
}
