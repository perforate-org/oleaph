//! Who deals.

use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::merkle::Digest;

use crate::hand::Seat;

/// The committee that deals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sitting {
    name: Digest,
    members: Vec<NodeId>,
    tolerance: Tolerance,
}

impl Sitting {
    /// That of `members`, in the order in which they sit, which `name` tells
    /// from all others, and which stands `tolerance`.
    #[must_use]
    pub const fn new(name: Digest, members: Vec<NodeId>, tolerance: Tolerance) -> Self {
        Self {
            name,
            members,
            tolerance,
        }
    }

    /// What tells the committee from all others.
    pub(crate) const fn name(&self) -> Digest {
        self.name
    }

    /// How many of its members may lie.
    pub(crate) const fn tolerance(&self) -> Tolerance {
        self.tolerance
    }

    /// The members but for `node`.
    pub(crate) fn others(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let members = self.members.iter().copied();
        members.filter(move |member| *member != node)
    }

    /// Where `node` is among the members, from 0.
    pub(crate) fn place_of(&self, node: NodeId) -> Option<usize> {
        self.members.iter().position(|member| *member == node)
    }

    /// Where `node` sits, if it is a member that can have shares.
    pub(crate) fn seat(&self, node: NodeId) -> Option<Seat> {
        Seat::new(self.place_of(node)?)
    }

    /// How many members come between `first` turns after the first member and
    /// `node`, going round.
    pub(crate) fn behind(&self, first: u64, node: NodeId) -> Option<u64> {
        let count = u64::try_from(self.members.len()).ok()?;
        let place = u64::try_from(self.place_of(node)?).ok()?;
        let first = first.checked_rem(count)?;
        place
            .saturating_add(count)
            .saturating_sub(first)
            .checked_rem(count)
    }
}
