//! Who tells a node of a change of what it read, whose answer it keeps up to
//! date.
//!
//! The leader of a crash fault tolerant shard does. No member of a Byzantine
//! fault tolerant one is believed alone, so as many read as one honest one
//! takes, and each of them watches: a change that one tells of is one that may
//! be, and nothing changed only once all of them said so.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use crate::remote::{Reply, Told};

/// Who watches what was read on a shard, and tells of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Voice {
    /// Whoever leads the shard.
    Leader,
    /// One member of its committee.
    Member(NodeId),
}

/// Whose word an answer that is kept up to date rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Trusting<'known> {
    /// That of as many as it takes to believe the shard, of which those named
    /// are asked last.
    Shard(&'known BTreeSet<NodeId>),
    /// That of the replica beside the client alone.
    Beside,
    /// That of this member alone, which is one of several that are asked.
    Member(NodeId),
}

/// What a read came to whose answer is to be kept up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attended {
    /// What each of these says, all of whom found the same: it takes every one
    /// of them to say that it did not change.
    By(Vec<(Voice, Told)>),
    /// This, which nobody watches.
    Unwatched(Reply),
}

impl Attended {
    /// What the `reply` of `voice` alone tells.
    #[must_use]
    pub fn of(voice: Voice, reply: Reply) -> Self {
        let Reply::Told(told) = reply else {
            return Self::Unwatched(reply);
        };
        Self::By(vec![(voice, *told)])
    }
}
