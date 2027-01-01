//! What replicas send each other.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::log::{Base, Entry, FastId, Testimony, put_u64s, too_long};
use crate::position::{Incarnation, Index, Position, Term, Time};

const REQUEST_VOTE: u8 = 0;
const VOTE: u8 = 1;
const APPEND: u8 = 2;
const ACK: u8 = 3;
const SNAPSHOT: u8 = 4;
const PRE_VOTE: u8 = 5;
const PRE_VOTED: u8 = 6;
const UNHEARD: u8 = 7;
const HANDOVER: u8 = 8;
const INQUIRY: u8 = 9;
const DISMISS: u8 = 10;

/// The most writes a replica tells the leader of in one
/// [`Message::Unheard`].
pub(crate) const MOST_UNHEARD: usize = 64;

const GRANTED: u8 = 0;
const REFUSED: u8 = 1;
const FORGOT: u8 = 2;
const GRANTED_LOST: u8 = 3;
const FORGOT_LOST: u8 = 4;

const VOTE_FOR: u8 = 0;
const REVIVE: u8 = 1;
const HANDED: u8 = 2;
const FOUND: u8 = 3;

const HOLDS: u8 = 0;
const LACKS: u8 = 1;
const TOOK: u8 = 2;

const COUNTS: u8 = 0;
const IDLE: u8 = 1;

const UNSTAMPED: u8 = 0;
const STAMPED: u8 = 1;

const UNKNOWN: u8 = 0;
const KNOWN: u8 = 1;

const TO_THE_END: u8 = 0;
const SHORT: u8 = 1;

/// Whether a voter's disk lost something it held, as far as the voter
/// knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Disk {
    /// It lost nothing.
    Kept,
    /// It did, or it held nothing when the voter started: the voter may
    /// lack what a quorum acknowledged.
    Lost,
}

/// Whether what a follower acknowledges counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Voice {
    /// It does.
    Counts,
    /// It does not: the follower started from an empty disk, and does not
    /// know whether it voted for a later leader before it lost one.
    Idle,
}

/// A voter's answer to a request for its vote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// It votes for the candidate in the message's term.
    Granted(Disk),
    /// It does not: it voted for another, or its log is more up to date.
    Refused,
    /// To a pre-vote: it does not, because it forgot what it
    /// acknowledged, and its log is no more up to date than the
    /// pre-candidate's. A pre-candidate that forgot too stands once every
    /// voter answered so, if enough of their disks lost nothing.
    Forgot(Disk),
}

/// What a candidate asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Plea {
    /// A vote, from a voter that did not forget.
    Vote,
    /// A vote to revive the shard, which some voter forgot: from every
    /// voter, which grants it even though it forgot, if the request names
    /// the incarnation it is in, in which it said it would. An old request
    /// would revive the shard over what it wrote since.
    Revive(Option<Incarnation>),
    /// A vote for the replica the leader of the term before handed its
    /// lead to: from a quorum, which grant it even while they wait for
    /// that leader, whose lease ended as it handed over.
    Handed,
    /// A vote for the replica that founds the shard, from a quorum: an
    /// empty replica grants it too, if the request names the incarnation
    /// it is in, in which it said it would. An old request would have it
    /// vote as if it were new after it lost its disk.
    Found(Option<Incarnation>),
}

/// What a candidate asks each voter, or a pre-candidate before it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ask {
    term: Term,
    last: Position,
    plea: Plea,
    incarnation: Incarnation,
}

impl Ask {
    /// A candidate in `incarnation`, whose log ends at `last`, asks for
    /// `plea` in `term`.
    #[must_use]
    pub const fn new(term: Term, last: Position, plea: Plea, incarnation: Incarnation) -> Self {
        Self {
            term,
            last,
            plea,
            incarnation,
        }
    }

    /// The term it stands in, or would.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// Where its log ends.
    #[must_use]
    pub const fn last(&self) -> Position {
        self.last
    }

    /// What it asks for.
    #[must_use]
    pub const fn plea(&self) -> Plea {
        self.plea
    }

    /// The candidate's incarnation. The answer repeats it: what it asked for
    /// before its disk lost something counts for nothing.
    #[must_use]
    pub const fn incarnation(&self) -> Incarnation {
        self.incarnation
    }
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
    /// It has the entries up to this index, but its log does not hold them
    /// yet: they differ from its own, and it takes them once an entry of the
    /// leader's term follows. Or its log starts after them, and it cannot tell
    /// whether they are its own. It counts for nothing but that they came.
    Took(Index),
}

/// A message between the replicas of one shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Message {
    /// A candidate asks for votes.
    RequestVote(Ask),
    /// A voter's answer.
    Vote {
        /// The voter's term.
        term: Term,
        /// Its answer.
        verdict: Verdict,
        /// The candidate's incarnation as it asked.
        asked: Incarnation,
        /// With a granted vote, the voter's records of writes on the fast
        /// path, from which the leader takes back those that may be done.
        testimony: Vec<Testimony>,
    },
    /// A pre-candidate asks whether a voter would vote for it in the term
    /// after its own, which it has not started.
    PreVote(Ask),
    /// A voter's answer to a pre-vote.
    PreVoted {
        /// The term the pre-candidate would stand in.
        term: Term,
        /// Whether it would vote for it.
        verdict: Verdict,
        /// The voter's incarnation.
        incarnation: Incarnation,
        /// The pre-candidate's incarnation as it asked.
        asked: Incarnation,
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
        /// The follower's incarnation: an answer from an earlier one may
        /// tell of entries it lost since.
        incarnation: Incarnation,
        /// Whether the answer counts.
        voice: Voice,
    },
    /// A witness tells the leader of records it held for long, of writes
    /// on the fast path its log does not hold: the leader drops those its
    /// log does not hold either.
    Unheard {
        /// The witness's term.
        term: Term,
        /// The writes, at most 64 of them.
        writes: Vec<FastId>,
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
    /// The leader hands its lead to a follower whose log holds all of its
    /// own, and has stepped down: the follower stands in the next term at
    /// once.
    Handover {
        /// The leader's term.
        term: Term,
    },
    /// A replica asks whether the members still name it: one that a
    /// change left out may never hear of the change.
    Inquiry {
        /// The replica's term.
        term: Term,
        /// Its incarnation.
        incarnation: Incarnation,
    },
    /// The leader tells a replica that its committed members leave out
    /// that it may drop its log.
    Dismiss {
        /// The leader's term.
        term: Term,
        /// The incarnation the replica starts as it drops its log: what an
        /// earlier one acknowledged counts for nothing from now on.
        incarnation: Incarnation,
        /// The last change of members, which is committed.
        left: Index,
    },
}

impl Message {
    /// The sender's term.
    #[must_use]
    pub const fn term(&self) -> Term {
        match self {
            Self::RequestVote(ask) | Self::PreVote(ask) => ask.term,
            Self::Vote { term, .. }
            | Self::PreVoted { term, .. }
            | Self::Ack { term, .. }
            | Self::Unheard { term, .. }
            | Self::Snapshot { term, .. }
            | Self::Handover { term }
            | Self::Inquiry { term, .. }
            | Self::Dismiss { term, .. } => *term,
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
            Self::RequestVote(ask) => put_ask(out, REQUEST_VOTE, ask),
            Self::PreVote(ask) => put_ask(out, PRE_VOTE, ask),
            Self::Vote {
                term,
                verdict,
                asked,
                testimony,
            } => {
                put_verdict(out, VOTE, *term, *verdict);
                put_u64s(out, [asked.get()]);
                let count =
                    u32::try_from(testimony.len()).map_err(|_| too_long(testimony.len()))?;
                out.extend_from_slice(&count.to_le_bytes());
                for record in testimony {
                    record.encode(out)?;
                }
            }
            Self::PreVoted {
                term,
                verdict,
                incarnation,
                asked,
            } => {
                put_verdict(out, PRE_VOTED, *term, *verdict);
                put_u64s(out, [incarnation.get(), asked.get()]);
            }
            Self::Append(append) => {
                out.push(APPEND);
                append.encode(out)?;
            }
            Self::Ack {
                term,
                answer,
                stamp,
                incarnation,
                voice,
            } => {
                out.push(ACK);
                put_u64s(out, [term.get()]);
                let (tag, index) = match answer {
                    Answer::Holds(index) => (HOLDS, index),
                    Answer::Lacks(index) => (LACKS, index),
                    Answer::Took(index) => (TOOK, index),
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
                put_u64s(out, [incarnation.get()]);
                out.push(match voice {
                    Voice::Counts => COUNTS,
                    Voice::Idle => IDLE,
                });
            }
            Self::Unheard { term, writes } => {
                out.push(UNHEARD);
                put_u64s(out, [term.get()]);
                let count = u32::try_from(writes.len()).map_err(|_| too_long(writes.len()))?;
                out.extend_from_slice(&count.to_le_bytes());
                for id in writes {
                    put_u64s(out, [id.gate(), id.seq()]);
                }
            }
            Self::Snapshot { term, base } => {
                out.push(SNAPSHOT);
                put_u64s(out, [term.get()]);
                base.encode(out)?;
            }
            Self::Handover { term } => {
                out.push(HANDOVER);
                put_u64s(out, [term.get()]);
            }
            Self::Inquiry { term, incarnation } => {
                out.push(INQUIRY);
                put_u64s(out, [term.get(), incarnation.get()]);
            }
            Self::Dismiss {
                term,
                incarnation,
                left,
            } => {
                out.push(DISMISS);
                put_u64s(out, [term.get(), incarnation.get(), left.get()]);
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
            REQUEST_VOTE => Self::RequestVote(ask(term, &mut reader)?),
            PRE_VOTE => Self::PreVote(ask(term, &mut reader)?),
            VOTE => {
                let verdict = verdict(&mut reader)?;
                let asked = Incarnation::new(reader.read()?);
                let count: u32 = reader.read()?;
                let mut testimony = Vec::new();
                for _ in 0..count {
                    testimony.push(Testimony::decode(&mut reader)?);
                }
                Self::Vote {
                    term,
                    verdict,
                    asked,
                    testimony,
                }
            }
            PRE_VOTED => Self::PreVoted {
                term,
                verdict: verdict(&mut reader)?,
                incarnation: Incarnation::new(reader.read()?),
                asked: Incarnation::new(reader.read()?),
            },
            APPEND => {
                let prev = position(&mut reader)?;
                let commit = Index::new(reader.read()?);
                let stamp = Time::from_millis(reader.read()?);
                let everywhere = Index::new(reader.read()?);
                let incarnation = known(&mut reader)?;
                let reach = match reader.read()? {
                    TO_THE_END => Reach::End,
                    SHORT => Reach::Short,
                    other => return Err(DecodeError::Tag(other)),
                };
                let count: u32 = reader.read()?;
                let mut entries = Vec::new();
                for _ in 0..count {
                    entries.push(Entry::decode(&mut reader)?);
                }
                Self::Append(
                    Append::new(term, prev, entries, commit)
                        .stamped(stamp)
                        .addressed(incarnation)
                        .spread(everywhere)
                        .reaching(reach),
                )
            }
            ACK => {
                let kind: u8 = reader.read()?;
                let index = Index::new(reader.read()?);
                let answer = match kind {
                    HOLDS => Answer::Holds(index),
                    LACKS => Answer::Lacks(index),
                    TOOK => Answer::Took(index),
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
                    incarnation: Incarnation::new(reader.read()?),
                    voice: match reader.read::<u8>()? {
                        COUNTS => Voice::Counts,
                        IDLE => Voice::Idle,
                        other => return Err(DecodeError::Tag(other)),
                    },
                }
            }
            UNHEARD => Self::Unheard {
                term,
                writes: unheard(&mut reader)?,
            },
            SNAPSHOT => Self::Snapshot {
                term,
                base: Base::decode(&mut reader)?,
            },
            HANDOVER => Self::Handover { term },
            INQUIRY => Self::Inquiry {
                term,
                incarnation: Incarnation::new(reader.read()?),
            },
            DISMISS => Self::Dismiss {
                term,
                incarnation: Incarnation::new(reader.read()?),
                left: Index::new(reader.read()?),
            },
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(message)
    }
}

/// The leader of `term` sends the entries that follow `prev` in its log,
/// how far it knows the log is committed, when its clock says it sent
/// them, and the follower's latest incarnation it heard from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Append {
    term: Term,
    prev: Position,
    entries: Vec<Entry>,
    commit: Index,
    stamp: Time,
    incarnation: Option<Incarnation>,
    everywhere: Index,
    reach: Reach,
}

/// How far the entries of an append run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reach {
    /// To the end of the leader's log, as it was when it sent them.
    End,
    /// The leader holds more, which it sends later.
    Short,
}

impl Append {
    /// Appends its fields to `out`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_u64s(
            out,
            [
                self.term.get(),
                self.prev.index().get(),
                self.prev.term().get(),
                self.commit.get(),
                self.stamp.as_millis(),
                self.everywhere.get(),
            ],
        );
        put_known(out, self.incarnation);
        out.push(match self.reach {
            Reach::End => TO_THE_END,
            Reach::Short => SHORT,
        });
        Entry::encode_all(&self.entries, out)
    }

    /// `entries` after `prev`, from the leader of `term`, which knows the
    /// log committed up to `commit`, stamped at the origin, to a follower
    /// it heard from in no incarnation, and knows of nothing that every
    /// member's disk holds. They run to the end of its log.
    #[must_use]
    pub const fn new(term: Term, prev: Position, entries: Vec<Entry>, commit: Index) -> Self {
        Self {
            term,
            prev,
            entries,
            commit,
            stamp: Time::from_millis(0),
            incarnation: None,
            everywhere: Index::ZERO,
            reach: Reach::End,
        }
    }

    /// The same, but the entries run as far as `reach` says.
    #[must_use]
    pub fn reaching(self, reach: Reach) -> Self {
        Self { reach, ..self }
    }

    /// How far its entries run.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        self.reach
    }

    /// The same, stamped at `stamp` by the leader's clock.
    #[must_use]
    pub fn stamped(self, stamp: Time) -> Self {
        Self { stamp, ..self }
    }

    /// The same, to a follower whose latest incarnation the leader heard
    /// from is `incarnation`.
    #[must_use]
    pub fn addressed(self, incarnation: Option<Incarnation>) -> Self {
        Self {
            incarnation,
            ..self
        }
    }

    /// The same, from a leader that knows every member's disk to hold its
    /// log up to `everywhere`.
    #[must_use]
    pub fn spread(self, everywhere: Index) -> Self {
        Self { everywhere, ..self }
    }

    /// How much of the leader's log every member's disk holds, as far as
    /// the leader knows.
    #[must_use]
    pub const fn everywhere(&self) -> Index {
        self.everywhere
    }

    /// The follower's latest incarnation the leader heard from, if any.
    #[must_use]
    pub const fn incarnation(&self) -> Option<Incarnation> {
        self.incarnation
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

    /// The term of its last entry, or of the one before its entries if it has
    /// none.
    pub(crate) fn last_term(&self) -> Term {
        self.entries
            .last()
            .map_or_else(|| self.prev.term(), Entry::term)
    }

    /// `next`, of the same leader, with these entries before its own: it
    /// starts among them, or right after.
    pub(crate) fn joined(self, next: Self) -> Self {
        let mut entries = self.entries;
        let held = self.prev.index().plus(entries.len());
        let held = held.unwrap_or_else(|| self.prev.index());
        let new = next.entries.into_iter().skip(held.since(next.prev.index()));
        entries.extend(new);
        Self {
            prev: self.prev,
            entries,
            ..next
        }
    }
}

/// A request for votes, or whether a voter would vote.
fn put_ask(out: &mut Vec<u8>, tag: u8, ask: &Ask) {
    out.push(tag);
    let last = ask.last;
    let numbers = [ask.term.get(), last.index().get(), last.term().get()];
    put_u64s(out, numbers);
    put_u64s(out, [ask.incarnation.get()]);
    match ask.plea {
        Plea::Vote => out.push(VOTE_FOR),
        Plea::Revive(incarnation) => {
            out.push(REVIVE);
            put_known(out, incarnation);
        }
        Plea::Handed => out.push(HANDED),
        Plea::Found(incarnation) => {
            out.push(FOUND);
            put_known(out, incarnation);
        }
    }
}

/// An incarnation, if it is known.
fn put_known(out: &mut Vec<u8>, incarnation: Option<Incarnation>) {
    match incarnation {
        Some(incarnation) => {
            out.push(KNOWN);
            put_u64s(out, [incarnation.get()]);
        }
        None => out.push(UNKNOWN),
    }
}

fn known(reader: &mut Reader<'_>) -> Result<Option<Incarnation>, DecodeError> {
    match reader.read::<u8>()? {
        UNKNOWN => Ok(None),
        KNOWN => Ok(Some(Incarnation::new(reader.read()?))),
        other => Err(DecodeError::Tag(other)),
    }
}

fn ask(term: Term, reader: &mut Reader<'_>) -> Result<Ask, DecodeError> {
    Ok(Ask {
        term,
        last: position(reader)?,
        incarnation: Incarnation::new(reader.read()?),
        plea: plea(reader)?,
    })
}

fn plea(reader: &mut Reader<'_>) -> Result<Plea, DecodeError> {
    match reader.read::<u8>()? {
        VOTE_FOR => Ok(Plea::Vote),
        REVIVE => Ok(Plea::Revive(known(reader)?)),
        HANDED => Ok(Plea::Handed),
        FOUND => Ok(Plea::Found(known(reader)?)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// A vote, or whether a voter would vote.
fn put_verdict(out: &mut Vec<u8>, tag: u8, term: Term, verdict: Verdict) {
    out.push(tag);
    put_u64s(out, [term.get()]);
    out.push(match verdict {
        Verdict::Granted(Disk::Kept) => GRANTED,
        Verdict::Granted(Disk::Lost) => GRANTED_LOST,
        Verdict::Refused => REFUSED,
        Verdict::Forgot(Disk::Kept) => FORGOT,
        Verdict::Forgot(Disk::Lost) => FORGOT_LOST,
    });
}

fn verdict(reader: &mut Reader<'_>) -> Result<Verdict, DecodeError> {
    match reader.read::<u8>()? {
        GRANTED => Ok(Verdict::Granted(Disk::Kept)),
        GRANTED_LOST => Ok(Verdict::Granted(Disk::Lost)),
        REFUSED => Ok(Verdict::Refused),
        FORGOT => Ok(Verdict::Forgot(Disk::Kept)),
        FORGOT_LOST => Ok(Verdict::Forgot(Disk::Lost)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// The writes a witness tells of, no more than it may.
fn unheard(reader: &mut Reader<'_>) -> Result<Vec<FastId>, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_UNHEARD) {
        return Err(DecodeError::Invalid);
    }
    (0..count)
        .map(|_| Ok(FastId::new(reader.read()?, reader.read()?)))
        .collect()
}

fn position(reader: &mut Reader<'_>) -> Result<Position, DecodeError> {
    let index = Index::new(reader.read()?);
    let term = Term::new(reader.read()?);
    Ok(Position::new(index, term))
}

#[cfg(test)]
mod tests;
