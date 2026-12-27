//! Which member goes first with what the members do for the shard's apps.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use crate::committee::Committee;

/// A member of a committee, and those of it that this member has heard nothing
/// of lately.
///
/// Each member finds alone when its turn is: two that think otherwise of who is
/// silent may both go first, which costs what the second does in vain, or
/// each wait for the other, as for one that just fell silent.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sitting<'c> {
    member: NodeId,
    committee: &'c Committee,
    silent: &'c BTreeSet<NodeId>,
}

impl<'c> Sitting<'c> {
    /// `member` of `committee`, `silent` of which make no blocks.
    pub(crate) const fn new(
        member: NodeId,
        committee: &'c Committee,
        silent: &'c BTreeSet<NodeId>,
    ) -> Self {
        Self {
            member,
            committee,
            silent,
        }
    }

    /// The member.
    pub(super) const fn member(self) -> NodeId {
        self.member
    }

    /// Its committee.
    pub(super) const fn committee(self) -> &'c Committee {
        self.committee
    }

    /// How many go before it with the task `number`: each member has others
    /// go first, so that none does more than its share, and the silent go
    /// last. `None` when it does not sit in the committee.
    pub(super) fn place(self, number: u64) -> Option<usize> {
        let members = || self.committee.members();
        let first = usize::try_from(number).unwrap_or_default();
        let first = first.checked_rem(members().count())?;
        let (heard, silent): (Vec<_>, Vec<_>) = members()
            .skip(first)
            .chain(members().take(first))
            .partition(|member| !self.silent.contains(member));
        let mut order = heard.into_iter().chain(silent);
        order.position(|member| member == self.member)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;

    use super::Sitting;
    use crate::fixture::committee;

    #[test]
    fn each_task_falls_on_a_member_and_the_silent_go_last() {
        let committee = committee();
        let places = |number, silent: &[u64]| {
            let silent: BTreeSet<_> = silent.iter().copied().map(NodeId::new).collect();
            let place = |node| Sitting::new(NodeId::new(node), &committee, &silent).place(number);
            [1, 2, 3, 4, 9].map(place)
        };
        let some = |each: [usize; 4]| {
            let [a, b, c, d] = each.map(Some);
            [a, b, c, d, None]
        };
        assert_eq!(places(0, &[]), some([0, 1, 2, 3]));
        assert_eq!(places(6, &[]), some([2, 3, 0, 1]));
        assert_eq!(places(6, &[3]), some([1, 2, 3, 0]), "the next goes first");
        assert_eq!(places(6, &[2, 4]), some([1, 3, 0, 2]));
    }
}
