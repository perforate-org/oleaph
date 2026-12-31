//! How far a member's commands may run ahead of what commits.
//!
//! A block's commands wait in every member's memory until a leader
//! block that commits reaches the block. A member whose blocks carry
//! commands faster than the leaders commit them would fill that memory,
//! so its blocks carry none once too many wait (`Window` in
//! `specs/dag/dag.qnt`), and the others take in none that does.
//!
//! Every member counts alike, from the blocks alone: an author's
//! commands wait from the last of its blocks that a leader block refers
//! to which a later block of the author claims committed. The claim is
//! one every member checks, and the leader block names what it swept
//! up, so no member's own view of what is committed comes into it.
//!
//! Only the author's blocks above the floor of the new one count: a
//! block under it is taken by no leader block that commits later, so
//! its commands wait no more, and go with a later one of the author's. A
//! member that keeps fewer rounds counts fewer, of blocks too old to be
//! committed.

use super::{Batch, BlockId, Round};

/// How many of a member's commands may wait at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    blocks: u64,
    bytes: u64,
}

impl Quota {
    /// At most `blocks` blocks with commands, of `bytes` bytes in all.
    #[must_use]
    pub const fn new(blocks: u64, bytes: u64) -> Self {
        Self { blocks, bytes }
    }

    /// Three quarters of it: what a member's commands take while it has
    /// something to offer until a height holds it, which goes with one
    /// block in four of those that may wait.
    #[expect(
        clippy::integer_division,
        reason = "a quarter, rounded down, is given up"
    )]
    pub(super) const fn sparing(self) -> Self {
        Self {
            blocks: self.blocks.saturating_sub(self.blocks / 4),
            bytes: self.bytes.saturating_sub(self.bytes / 4),
        }
    }
}

impl Default for Quota {
    /// Sixteen blocks, of 16 MiB in all: room for four full ones, or for four
    /// of the largest parcels.
    fn default() -> Self {
        let bytes = u64::try_from(Batch::LIMIT).unwrap_or(u64::MAX);
        Self::new(16, bytes.saturating_mul(4))
    }
}

/// Commands: the blocks that carry them, and their bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Load {
    blocks: u64,
    bytes: u64,
}

/// What a block's author has made and seen swept up, as of the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tally {
    /// Its author's block of the round before.
    own: Option<BlockId>,
    /// The commands of its author's blocks up to this one.
    made: Load,
    /// Of those, the commands up to the last block swept up.
    swept: Load,
    /// The round of that block.
    free: Round,
}

impl Tally {
    /// The tally of a block of round 0.
    pub(super) const FIRST: Self = Self {
        own: None,
        made: Load {
            blocks: 0,
            bytes: 0,
        },
        swept: Load {
            blocks: 0,
            bytes: 0,
        },
        free: Round::FIRST,
    };

    /// The tally of the block after `own`, whose tally is `self`,
    /// before what the block claims and carries.
    pub(super) const fn after(self, own: BlockId) -> Self {
        Self {
            own: Some(own),
            ..self
        }
    }

    /// The block's author's block of the round before.
    pub(super) const fn own(self) -> Option<BlockId> {
        self.own
    }

    /// The commands of the author's blocks up to the block.
    pub(super) const fn made(self) -> Load {
        self.made
    }

    /// The round of the last of the author's blocks swept up.
    pub(super) const fn free(self) -> Round {
        self.free
    }

    /// Notes that a leader block the block claims committed refers to
    /// the author's block of `round`, up to which its blocks carry
    /// `made`.
    pub(super) fn sweep(&mut self, round: Round, made: Load) {
        // The later of the two: one block of a round is among those the
        // block comes after.
        let swept = [(self.free, self.swept), (round, made)];
        if let Some((free, load)) = swept.into_iter().max_by_key(|(of, _)| *of) {
            self.free = free;
            self.swept = load;
        }
    }

    /// How many bytes of commands the block may carry within `quota`:
    /// `None` when it may carry none, however few.
    pub(super) fn room(self, quota: Quota) -> Option<u64> {
        let blocks = self.made.blocks.saturating_sub(self.swept.blocks);
        let bytes = self.made.bytes.saturating_sub(self.swept.bytes);
        blocks
            .lt(&quota.blocks)
            .then(|| quota.bytes.checked_sub(bytes))
            .flatten()
    }

    /// Notes that the block carries `bytes` of commands, if it may
    /// within `quota`: `None` if it may not.
    pub(super) fn carry(self, bytes: u32, quota: Quota) -> Option<Self> {
        let bytes = u64::from(bytes);
        let _room = self.room(quota).filter(|room| bytes.le(room))?;
        Some(Self {
            made: Load {
                blocks: self.made.blocks.saturating_add(1),
                bytes: self.made.bytes.saturating_add(bytes),
            },
            ..self
        })
    }
}
