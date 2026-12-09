//! What replicas send each other.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::log::{Base, Entry, put_u64s, too_long};
use crate::position::{Index, Position, Term};

const REQUEST_VOTE: u8 = 0;
const VOTE: u8 = 1;
const APPEND: u8 = 2;
const ACK: u8 = 3;
const SNAPSHOT: u8 = 4;

const GRANTED: u8 = 0;
const REFUSED: u8 = 1;

const HOLDS: u8 = 0;
const LACKS: u8 = 1;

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
    /// The leader's snapshot, for a follower that lacks entries the
    /// leader no longer holds. The state it stands for travels beside it,
    /// as the driver carries it.
    Snapshot {
        /// The leader's term.
        term: Term,
        /// Where the snapshot ends.
        base: Base,
    },
}

impl Message {
    /// The sender's term.
    #[must_use]
    pub const fn term(&self) -> Term {
        match self {
            Self::RequestVote { term, .. }
            | Self::Vote { term, .. }
            | Self::Ack { term, .. }
            | Self::Snapshot { term, .. } => *term,
            Self::Append(append) => append.term,
        }
    }

    /// Appends the message's binary form to `out`.
    ///
    /// # Errors
    ///
    /// When a command is longer than `u32::MAX` bytes or an append holds
    /// more than `u32::MAX` entries.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::RequestVote { term, last } => {
                out.push(REQUEST_VOTE);
                put_u64s(out, [term.get(), last.index().get(), last.term().get()]);
            }
            Self::Vote { term, verdict } => {
                out.push(VOTE);
                put_u64s(out, [term.get()]);
                out.push(match verdict {
                    Verdict::Granted => GRANTED,
                    Verdict::Refused => REFUSED,
                });
            }
            Self::Append(append) => {
                out.push(APPEND);
                let prev = append.prev();
                put_u64s(
                    out,
                    [
                        append.term().get(),
                        prev.index().get(),
                        prev.term().get(),
                        append.commit().get(),
                    ],
                );
                let entries = append.entries();
                let count = u32::try_from(entries.len()).map_err(|_| too_long(entries.len()))?;
                out.extend_from_slice(&count.to_le_bytes());
                for entry in entries {
                    entry.encode(out)?;
                }
            }
            Self::Ack { term, answer } => {
                out.push(ACK);
                put_u64s(out, [term.get()]);
                let (tag, index) = match answer {
                    Answer::Holds(index) => (HOLDS, index),
                    Answer::Lacks(index) => (LACKS, index),
                };
                out.push(tag);
                put_u64s(out, [index.get()]);
            }
            Self::Snapshot { term, base } => {
                out.push(SNAPSHOT);
                put_u64s(out, [term.get()]);
                base.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads a message that takes up all of `bytes`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when `bytes` end inside it,
    /// [`DecodeError::Trailing`] when bytes are left after it, and
    /// [`DecodeError::Tag`] for an unknown kind of message, verdict,
    /// answer or payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let tag: u8 = reader.read()?;
        let term = Term::new(reader.read()?);
        let message = match tag {
            REQUEST_VOTE => {
                let last = position(&mut reader)?;
                Self::RequestVote { term, last }
            }
            VOTE => {
                let verdict = match reader.read::<u8>()? {
                    GRANTED => Verdict::Granted,
                    REFUSED => Verdict::Refused,
                    other => return Err(DecodeError::Tag(other)),
                };
                Self::Vote { term, verdict }
            }
            APPEND => {
                let prev = position(&mut reader)?;
                let commit = Index::new(reader.read()?);
                let count: u32 = reader.read()?;
                let mut entries = Vec::new();
                for _ in 0..count {
                    entries.push(Entry::decode(&mut reader)?);
                }
                Self::Append(Append::new(term, prev, entries, commit))
            }
            ACK => {
                let kind: u8 = reader.read()?;
                let index = Index::new(reader.read()?);
                let answer = match kind {
                    HOLDS => Answer::Holds(index),
                    LACKS => Answer::Lacks(index),
                    other => return Err(DecodeError::Tag(other)),
                };
                Self::Ack { term, answer }
            }
            SNAPSHOT => Self::Snapshot {
                term,
                base: Base::decode(&mut reader)?,
            },
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(message)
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

fn position(reader: &mut Reader<'_>) -> Result<Position, DecodeError> {
    let index = Index::new(reader.read()?);
    let term = Term::new(reader.read()?);
    Ok(Position::new(index, term))
}

#[cfg(test)]
mod tests;
