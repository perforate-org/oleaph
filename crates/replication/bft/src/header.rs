//! A block's name, place and content.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_cow::Id;

use crate::committee::Domain;
use crate::view::{Epoch, Rank};

/// Derives the name of a member's block of round 0, which no one makes.
const GENESIS_CONTEXT: &str = "oleaph 2026-12 bft dag genesis";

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

/// How far under a block the blocks of others it refers to may be, and
/// under a leader block the blocks its sub-DAG takes: what lies deeper
/// is under the floor, which no member need keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depth(u64);

impl Depth {
    /// The depth `rounds`: a block of round `r` reaches down to round
    /// `r - rounds + 1`.
    #[must_use]
    pub const fn new(rounds: u64) -> Self {
        Self(rounds)
    }

    /// Whether a block of round `under` is above the floor of a block of
    /// round `of`.
    #[must_use]
    pub const fn reaches(self, of: Round, under: Round) -> bool {
        under.0.saturating_add(self.0) > of.0
    }

    /// How many rounds go by between two offers of what a member offers until
    /// a height holds it: a quarter of the way to a floor, so that one of
    /// them at least lies above it.
    #[must_use]
    #[expect(clippy::integer_division, reason = "sooner is as good")]
    pub(crate) const fn between_offers(self) -> u64 {
        match self.0 / 4 {
            0 => 1,
            rounds => rounds,
        }
    }

    /// Whether a member that last committed a leader block of round
    /// `committed` keeps the blocks of `round`: those above two floors
    /// under what it committed.
    ///
    /// The leader blocks it has yet to commit take blocks above their
    /// floors, none lower than a floor under `committed`, and a block
    /// there is checked by blocks no further than another floor under
    /// it.
    #[must_use]
    pub const fn keeps(self, committed: Round, round: Round) -> bool {
        round.0.saturating_add(self.0).saturating_add(self.0) > committed.0
    }

    /// The first round of which a member that last committed a leader
    /// block of round `committed` keeps the blocks ([`Self::keeps`]).
    #[must_use]
    pub const fn first_kept(self, committed: Round) -> Round {
        match committed.0.checked_sub(self.0.saturating_add(self.0)) {
            Some(under) => Round(under.saturating_add(1)),
            None => Round::FIRST,
        }
    }
}

impl Default for Depth {
    /// Sixty-four rounds: a few seconds of rounds, in which the leaders
    /// sweep up every block that reaches them.
    fn default() -> Self {
        Self(64)
    }
}

/// A block as another refers to it: by its round and author with its
/// name, so that a member that does not hold it knows where it lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cited {
    round: Round,
    author: NodeId,
    id: BlockId,
}

impl Cited {
    /// The block `id`, which `author` made in `round`.
    #[must_use]
    pub const fn new(round: Round, author: NodeId, id: BlockId) -> Self {
        Self { round, author, id }
    }

    /// Its round.
    #[must_use]
    pub const fn round(self) -> Round {
        self.round
    }

    /// Who made it.
    #[must_use]
    pub const fn author(self) -> NodeId {
        self.author
    }

    /// Its name.
    #[must_use]
    pub const fn id(self) -> BlockId {
        self.id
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

impl Id for BlockId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(key.try_into().ok()?))
    }
}

impl BlockId {
    /// The name `hash`.
    #[must_use]
    pub const fn new(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The name of `author`'s block of round 0 in `epoch` of `domain`:
    /// the block every member holds from the start, and no one signs.
    #[must_use]
    pub fn genesis(domain: Domain, epoch: Epoch, author: NodeId) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(GENESIS_CONTEXT);
        let _domain = hasher.update(domain.as_bytes());
        let _epoch = hasher.update(&epoch.get().to_le_bytes());
        let _author = hasher.update(&author.get().to_le_bytes());
        Self(*hasher.finalize().as_bytes())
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
    refs: BTreeSet<Cited>,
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
        refs: impl IntoIterator<Item = Cited>,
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
    pub(crate) const fn first(author: NodeId) -> Self {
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

    /// The names of the blocks it refers to, in the order of their
    /// rounds, then authors.
    pub fn refs(&self) -> impl Iterator<Item = BlockId> + '_ {
        self.refs.iter().map(|cited| cited.id())
    }

    /// The blocks it refers to, in the order of their rounds, then
    /// authors.
    pub fn cited(&self) -> impl Iterator<Item = Cited> + '_ {
        self.refs.iter().copied()
    }

    /// Itself as another block refers to it, by its name `id`.
    #[must_use]
    pub const fn cite(&self, id: BlockId) -> Cited {
        Cited::new(self.round, self.author, id)
    }

    /// Whether it refers to `block`.
    #[must_use]
    pub fn refers_to(&self, block: BlockId) -> bool {
        self.refs().any(|id| id == block)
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
