//! A block's name, place and content.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use crate::view::Rank;

/// A round of the DAG: every member makes one block in each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Round(u64);

impl Round {
    /// The round of the DAG's first blocks, which no member makes.
    pub const FIRST: Self = Self(0);

    /// The round `round`.
    #[must_use]
    pub const fn new(round: u64) -> Self {
        Self(round)
    }

    /// Its number, from 0.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The round after it, or `None` after the last.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(round) => Some(Self(round)),
            None => None,
        }
    }

    /// The round before it, or `None` before the first.
    #[must_use]
    pub const fn before(self) -> Option<Self> {
        match self.0.checked_sub(1) {
            Some(round) => Some(Self(round)),
            None => None,
        }
    }
}

/// A leader's place: the `rank`th leader of a round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Slot {
    round: Round,
    rank: Rank,
}

impl Slot {
    /// The slot of `rank` in `round`.
    #[must_use]
    pub const fn new(round: Round, rank: Rank) -> Self {
        Self { round, rank }
    }

    /// Its round.
    #[must_use]
    pub const fn round(self) -> Round {
        self.round
    }

    /// Its rank in the round.
    #[must_use]
    pub const fn rank(self) -> Rank {
        self.rank
    }
}

/// A block's name: the hash of its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId([u8; 32]);

impl BlockId {
    /// The name `hash`.
    #[must_use]
    pub const fn new(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// What a block claims of a leader slot two rounds before it: what its
/// author's DAG showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Claim {
    /// A quorum's blocks vote for this block of the slot.
    Commit(BlockId),
    /// A quorum's blocks vote to skip the slot.
    Skip,
}

/// What the rules read of a block: who made it, in which round, the
/// blocks it refers to and what it claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    author: NodeId,
    round: Round,
    refs: BTreeSet<BlockId>,
    claims: BTreeMap<Rank, Claim>,
    /// How many bytes of commands it carries, if any.
    load: Option<u32>,
}

impl Header {
    /// `author`'s block of `round`, which refers to `refs` and claims
    /// `claims` of the slots of the round two before, by their rank.
    #[must_use]
    pub fn new(
        author: NodeId,
        round: Round,
        refs: impl IntoIterator<Item = BlockId>,
        claims: impl IntoIterator<Item = (Rank, Claim)>,
    ) -> Self {
        Self {
            author,
            round,
            refs: refs.into_iter().collect(),
            claims: claims.into_iter().collect(),
            load: None,
        }
    }

    /// The same block, which carries `bytes` of commands.
    #[must_use]
    pub const fn carrying(mut self, bytes: u32) -> Self {
        self.load = Some(bytes);
        self
    }

    /// `author`'s block of round 0.
    pub(super) const fn first(author: NodeId) -> Self {
        Self {
            author,
            round: Round::FIRST,
            refs: BTreeSet::new(),
            claims: BTreeMap::new(),
            load: None,
        }
    }

    /// Who made it.
    #[must_use]
    pub const fn author(&self) -> NodeId {
        self.author
    }

    /// Its round.
    #[must_use]
    pub const fn round(&self) -> Round {
        self.round
    }

    /// The blocks it refers to, in the order of their names.
    pub fn refs(&self) -> impl Iterator<Item = BlockId> + '_ {
        self.refs.iter().copied()
    }

    /// Whether it refers to `block`.
    #[must_use]
    pub fn refers_to(&self, block: BlockId) -> bool {
        self.refs.contains(&block)
    }

    /// What it claims, by the rank of the slot.
    pub fn claims(&self) -> impl Iterator<Item = (Rank, Claim)> + '_ {
        self.claims.iter().map(|(rank, claim)| (*rank, *claim))
    }

    /// How many bytes of commands it carries: `None` for a block that
    /// carries none.
    #[must_use]
    pub const fn load(&self) -> Option<u32> {
        self.load
    }

    /// What it claims of the slot of `rank`, two rounds before it.
    #[must_use]
    pub fn claim(&self, rank: Rank) -> Option<Claim> {
        self.claims.get(&rank).copied()
    }
}
