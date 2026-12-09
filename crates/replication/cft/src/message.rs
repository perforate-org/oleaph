//! What replicas send each other.

use crate::log::Entry;
use crate::position::{Index, Position, Term};

/// A voter's answer to a request for its vote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// It votes for the candidate in the message's term.
    Granted,
    /// It does not: it voted for another, or its log is more up to date.
    Refused,
}

/// A follower's answer to entries from a leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// Its disk holds the leader's log up to this index.
    Holds(Index),
    /// Its log does not hold the entry the message's entries follow; it
    /// ends at this index, so the leader sends from no later than there.
    Lacks(Index),
}

/// A message between the replicas of one shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Message {
    /// A candidate asks for votes in `term`; its log ends at `last`.
    RequestVote {
        /// The candidate's term.
        term: Term,
        /// Where its log ends.
        last: Position,
    },
    /// A voter's answer.
    Vote {
        /// The voter's term.
        term: Term,
        /// Its answer.
        verdict: Verdict,
    },
    /// The leader sends entries.
    Append(Append),
    /// A follower's answer to `Append`.
    Ack {
        /// The follower's term.
        term: Term,
        /// What it holds.
        answer: Answer,
    },
}

impl Message {
    /// The sender's term.
    #[must_use]
    pub const fn term(&self) -> Term {
        match self {
            Self::RequestVote { term, .. } | Self::Vote { term, .. } | Self::Ack { term, .. } => {
                *term
            }
            Self::Append(append) => append.term,
        }
    }
}

/// The leader of `term` sends the entries that follow `prev` in its log,
/// and how far it knows the log is committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Append {
    term: Term,
    prev: Position,
    entries: Vec<Entry>,
    commit: Index,
}

impl Append {
    /// `entries` after `prev`, from the leader of `term`, which knows the
    /// log committed up to `commit`.
    #[must_use]
    pub const fn new(term: Term, prev: Position, entries: Vec<Entry>, commit: Index) -> Self {
        Self {
            term,
            prev,
            entries,
            commit,
        }
    }

    /// The leader's term.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// The entry the entries follow.
    #[must_use]
    pub const fn prev(&self) -> Position {
        self.prev
    }

    /// The entries; none for a heartbeat.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The leader's commit index.
    #[must_use]
    pub const fn commit(&self) -> Index {
        self.commit
    }

    /// Where its last entry sits in the leader's log.
    #[must_use]
    pub fn last(&self) -> Index {
        self.prev
            .index()
            .plus(self.entries.len())
            .unwrap_or_else(|| self.prev.index())
    }
}
