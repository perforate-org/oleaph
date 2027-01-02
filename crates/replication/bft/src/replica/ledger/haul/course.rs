//! Where a ledger's state comes from, which says where its checkpoints
//! fall and whether it holds the state at all.

use crate::checkpoint::{Height, Interval};

/// Where a ledger's state comes from, and every how many blocks it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Course {
    interval: Interval,
    origin: Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A charter's shard: a checkpoint every interval.
    Chartered,
    /// A shard a split made, from the keys the split handed on: a
    /// checkpoint at its first block too, so that a member that missed
    /// the split soon has a certified state to take.
    Parted,
    /// A shard a split made while the replica took the state of the shard
    /// it split from, past the split: it holds nothing until it takes the
    /// state at a checkpoint the shard's committee certified.
    Awaited,
}

impl Course {
    /// That of a charter's shard.
    pub(in crate::replica::ledger) const CHARTERED: Self = Self::from(Origin::Chartered);

    /// That of a shard a split made, which holds what the split handed on.
    pub(in crate::replica::ledger) const PARTED: Self = Self::from(Origin::Parted);

    /// That of a shard a split made, whose state is yet to be taken.
    pub(in crate::replica::ledger) const AWAITED: Self = Self::from(Origin::Awaited);

    const fn from(origin: Origin) -> Self {
        Self {
            interval: Interval::DEFAULT,
            origin,
        }
    }

    /// The same, with a checkpoint every `interval` blocks.
    pub(in crate::replica::ledger) const fn every(self, interval: Interval) -> Self {
        Self { interval, ..self }
    }

    /// The same, once the replica took the state at a checkpoint.
    pub(in crate::replica::ledger) const fn taken(self) -> Self {
        let origin = match self.origin {
            Origin::Chartered => Origin::Chartered,
            Origin::Parted | Origin::Awaited => Origin::Parted,
        };
        Self { origin, ..self }
    }

    /// Whether the state is yet to be taken.
    pub(crate) const fn awaits(self) -> bool {
        matches!(self.origin, Origin::Awaited)
    }

    /// Whether a checkpoint falls at `height`.
    pub(crate) fn falls(self, height: Height) -> bool {
        let first = Height::ZERO.next() == Some(height);
        match self.origin {
            Origin::Parted => first || self.interval.at(height),
            Origin::Chartered | Origin::Awaited => self.interval.at(height),
        }
    }
}
