//! What replicas send each other.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::log::{Base, Entry, put_u64s, too_long};
use crate::position::{Index, Position, Term, Time};

const REQUEST_VOTE: u8 = 0;
const VOTE: u8 = 1;
const APPEND: u8 = 2;
const ACK: u8 = 3;
const SNAPSHOT: u8 = 4;
const PRE_VOTE: u8 = 5;
const PRE_VOTED: u8 = 6;

const GRANTED: u8 = 0;
const REFUSED: u8 = 1;

const HOLDS: u8 = 0;
const LACKS: u8 = 1;

const UNSTAMPED: u8 = 0;
const STAMPED: u8 = 1;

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
    /// A pre-candidate asks whether a voter would vote for it in `term`,
    /// the term after its own, which it has not started; its log ends at
    /// `last`.
    PreVote {
        /// The term it would stand in.
        term: Term,
        /// Where its log ends.
        last: Position,
    },
    /// A voter's answer to a pre-vote.
    PreVoted {
        /// The term the pre-candidate would stand in.
        term: Term,
        /// Whether it would vote for it.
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
        /// The latest stamp of an append from the leader it waits for
        /// since it took that append, if it took one in this term.
        stamp: Option<Time>,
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
            | Self::PreVote { term, .. }
            | Self::PreVoted { term, .. }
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
            Self::RequestVote { term, last } => put_ask(out, REQUEST_VOTE, *term, *last),
            Self::PreVote { term, last } => put_ask(out, PRE_VOTE, *term, *last),
            Self::Vote { term, verdict } => put_verdict(out, VOTE, *term, *verdict),
            Self::PreVoted { term, verdict } => put_verdict(out, PRE_VOTED, *term, *verdict),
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
                        append.stamp().as_millis(),
                    ],
                );
                let entries = append.entries();
                let count = u32::try_from(entries.len()).map_err(|_| too_long(entries.len()))?;
                out.extend_from_slice(&count.to_le_bytes());
                for entry in entries {
                    entry.encode(out)?;
                }
            }
            Self::Ack {
                term,
                answer,
                stamp,
            } => {
                out.push(ACK);
                put_u64s(out, [term.get()]);
                let (tag, index) = match answer {
                    Answer::Holds(index) => (HOLDS, index),
                    Answer::Lacks(index) => (LACKS, index),
                };
                out.push(tag);
                put_u64s(out, [index.get()]);
                match stamp {
                    Some(stamp) => {
                        out.push(STAMPED);
                        put_u64s(out, [stamp.as_millis()]);
                    }
                    None => out.push(UNSTAMPED),
                }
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
            REQUEST_VOTE => Self::RequestVote {
                term,
                last: position(&mut reader)?,
            },
            PRE_VOTE => Self::PreVote {
                term,
                last: position(&mut reader)?,
            },
            VOTE => Self::Vote {
                term,
                verdict: verdict(&mut reader)?,
            },
            PRE_VOTED => Self::PreVoted {
                term,
                verdict: verdict(&mut reader)?,
            },
            APPEND => {
                let prev = position(&mut reader)?;
                let commit = Index::new(reader.read()?);
                let stamp = Time::from_millis(reader.read()?);
                let count: u32 = reader.read()?;
                let mut entries = Vec::new();
                for _ in 0..count {
                    entries.push(Entry::decode(&mut reader)?);
                }
                Self::Append(Append::new(term, prev, entries, commit).stamped(stamp))
            }
            ACK => {
                let kind: u8 = reader.read()?;
                let index = Index::new(reader.read()?);
                let answer = match kind {
                    HOLDS => Answer::Holds(index),
                    LACKS => Answer::Lacks(index),
                    other => return Err(DecodeError::Tag(other)),
                };
                let stamp = match reader.read::<u8>()? {
                    UNSTAMPED => None,
                    STAMPED => Some(Time::from_millis(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                Self::Ack {
                    term,
                    answer,
                    stamp,
                }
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
/// how far it knows the log is committed, and when its clock says it sent
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Append {
    term: Term,
    prev: Position,
    entries: Vec<Entry>,
    commit: Index,
    stamp: Time,
}

impl Append {
    /// `entries` after `prev`, from the leader of `term`, which knows the
    /// log committed up to `commit`, stamped at the origin.
    #[must_use]
    pub const fn new(term: Term, prev: Position, entries: Vec<Entry>, commit: Index) -> Self {
        Self {
            term,
            prev,
            entries,
            commit,
            stamp: Time::from_millis(0),
        }
    }

    /// The same, stamped at `stamp` by the leader's clock.
    #[must_use]
    pub fn stamped(self, stamp: Time) -> Self {
        Self { stamp, ..self }
    }

    /// When the leader's clock says it sent it.
    #[must_use]
    pub const fn stamp(&self) -> Time {
        self.stamp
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

/// A request for votes, or whether a voter would vote.
fn put_ask(out: &mut Vec<u8>, tag: u8, term: Term, last: Position) {
    out.push(tag);
    put_u64s(out, [term.get(), last.index().get(), last.term().get()]);
}

/// A vote, or whether a voter would vote.
fn put_verdict(out: &mut Vec<u8>, tag: u8, term: Term, verdict: Verdict) {
    out.push(tag);
    put_u64s(out, [term.get()]);
    out.push(match verdict {
        Verdict::Granted => GRANTED,
        Verdict::Refused => REFUSED,
    });
}

fn verdict(reader: &mut Reader<'_>) -> Result<Verdict, DecodeError> {
    match reader.read::<u8>()? {
        GRANTED => Ok(Verdict::Granted),
        REFUSED => Ok(Verdict::Refused),
        other => Err(DecodeError::Tag(other)),
    }
}

fn position(reader: &mut Reader<'_>) -> Result<Position, DecodeError> {
    let index = Index::new(reader.read()?);
    let term = Term::new(reader.read()?);
    Ok(Position::new(index, term))
}

#[cfg(test)]
mod tests;
