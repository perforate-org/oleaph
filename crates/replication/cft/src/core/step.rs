//! What a replica asks its driver to do after each event.

use oleaph_consensus::NodeId;

use super::disk::WriteId;
use crate::log::{Base, Entry, Testimony};
use crate::message::Message;
use crate::position::{Incarnation, Index, Position, Term};

/// How a replica keeps its log: in step with its disk, or loose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Keeping {
    /// It counts only what its disk holds: a follower acknowledges it,
    /// and a leader commits on a quorum's disks.
    #[default]
    Synced,
    /// Its disk syncs now and then: a follower acknowledges what its log
    /// holds in memory, and a leader commits on a quorum's memories. A
    /// crash may lose what it acknowledged.
    Loose,
}

/// Whether a replica still holds everything it acknowledged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Recall {
    /// It does.
    #[default]
    Whole,
    /// It crashed while loose and has not caught up with a leader since:
    /// it may have lost entries it acknowledged, so it votes only for a
    /// revival, and stands only for one.
    Forgetful,
}

/// What a replica must not forget across a crash, besides its log.
///
/// That is its term, whom it voted for in it, how it keeps its log, whether it forgot,
/// its incarnation, where its log ended when it last dropped it, and the change it did so for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hard {
    term: Term,
    vote: Option<NodeId>,
    keeping: Keeping,
    recall: Recall,
    incarnation: Incarnation,
    ended: Position,
    left: Index,
}

impl Hard {
    /// In `term`, having voted for `vote`, its log synced and whole.
    #[must_use]
    pub const fn new(term: Term, vote: Option<NodeId>) -> Self {
        Self {
            term,
            vote,
            keeping: Keeping::Synced,
            recall: Recall::Whole,
            incarnation: Incarnation::new(0),
            ended: Position::ORIGIN,
            left: Index::ZERO,
        }
    }

    /// As it is, but keeping its log as `keeping` says and recalling as
    /// `recall` says.
    #[must_use]
    pub const fn kept(self, keeping: Keeping, recall: Recall) -> Self {
        Self {
            keeping,
            recall,
            ..self
        }
    }

    /// As it is, but in `incarnation`.
    #[must_use]
    pub const fn incarnated(self, incarnation: Incarnation) -> Self {
        Self {
            incarnation,
            ..self
        }
    }

    /// As it is, but having dropped a log that ended at `ended`, as the
    /// change at `left`, or one before, left it out.
    #[must_use]
    pub const fn dropped(self, ended: Position, left: Index) -> Self {
        Self {
            ended,
            left,
            ..self
        }
    }

    /// As it is, but in `term` having voted for `vote`.
    pub(crate) const fn voted(self, term: Term, vote: Option<NodeId>) -> Self {
        Self { term, vote, ..self }
    }

    /// The term.
    #[must_use]
    pub const fn term(self) -> Term {
        self.term
    }

    /// The vote cast in it.
    #[must_use]
    pub const fn vote(self) -> Option<NodeId> {
        self.vote
    }

    /// How it keeps its log.
    #[must_use]
    pub const fn keeping(self) -> Keeping {
        self.keeping
    }

    /// Whether it forgot.
    #[must_use]
    pub const fn recall(self) -> Recall {
        self.recall
    }

    /// How many times it crashed while loose, or dropped its log.
    #[must_use]
    pub const fn incarnation(self) -> Incarnation {
        self.incarnation
    }

    /// Where its log ended when it last dropped it, [`Position::ORIGIN`]
    /// if it never did: it votes as if it still held that log.
    #[must_use]
    pub const fn ended(self) -> Position {
        self.ended
    }

    /// The last change it knows of that it dropped its log over: neither
    /// that one nor any before makes it drop another.
    #[must_use]
    pub const fn left(self) -> Index {
        self.left
    }
}

/// A write to the log on disk: keep the first `keep` entries, drop the
/// rest, and append `entries` after them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    id: WriteId,
    keep: Index,
    entries: Vec<Entry>,
}

impl Write {
    pub(crate) const fn new(id: WriteId, keep: Index, entries: Vec<Entry>) -> Self {
        Self { id, keep, entries }
    }

    /// The write's id, for [`Event::Synced`](super::Event::Synced).
    #[must_use]
    pub const fn id(&self) -> WriteId {
        self.id
    }

    /// How many entries it keeps.
    #[must_use]
    pub const fn keep(&self) -> Index {
        self.keep
    }

    /// The entries it appends.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The term of the entry it puts at `at`, if it puts one there.
    #[must_use]
    pub fn term_at(&self, at: Index) -> Option<Term> {
        let offset = at.get().checked_sub(self.keep.get())?.checked_sub(1)?;
        let offset = usize::try_from(offset).ok()?;
        self.entries.get(offset).map(Entry::term)
    }
}

/// A [`Step`] taken apart, in the order a driver carries it out: the
/// term and vote, the snapshot, the writes, the messages and the commit.
pub type Parts = (
    Option<Hard>,
    Option<Snapshot>,
    Vec<Testimony>,
    Vec<Write>,
    Vec<Outgoing>,
    Option<Index>,
);

/// A snapshot to put in place of the log's first entries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Snapshot {
    /// Its own machine's state, as applied up to the base: the driver
    /// keeps the image of it it took there, and the log on disk drops the
    /// entries up to the base and keeps those after it, `tail`.
    Taken {
        /// Where it ends.
        base: Base,
        /// The entries after it.
        tail: Vec<Entry>,
    },
    /// The leader's: the machine takes the state the leader sent with
    /// it, and the log on disk drops every entry.
    Received(Base),
    /// None: the members left the replica out, and it drops its log and
    /// its machine's state, and keeps its [`Hard`] state alone.
    Dropped,
}

impl Snapshot {
    /// Takes it apart: where it ends, and the entries the log keeps after
    /// it.
    #[must_use]
    pub fn into_parts(self) -> (Base, Vec<Entry>) {
        match self {
            Self::Taken { base, tail } => (base, tail),
            Self::Received(base) => (base, Vec::new()),
            Self::Dropped => (Base::default(), Vec::new()),
        }
    }
}

/// A message to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    to: NodeId,
    message: Message,
}

impl Outgoing {
    /// Its addressee.
    #[must_use]
    pub const fn to(&self) -> NodeId {
        self.to
    }

    /// The message.
    #[must_use]
    pub const fn message(&self) -> &Message {
        &self.message
    }

    /// Takes it apart: its addressee and the message.
    #[must_use]
    pub fn into_parts(self) -> (NodeId, Message) {
        (self.to, self.message)
    }
}

/// What the driver does after an event, in this order:
///
/// 1. Writes [`Step::hard`], if any, and [`Step::snapshot`], if any, and
///    syncs them: no message may leave before the term, the vote and the
///    snapshot it rests on are on disk.
/// 2. Hands [`Step::testimony`] and then [`Step::writes`] to the log on
///    disk, in order, and reports each sync with
///    [`Event::Synced`](super::Event::Synced). It need not wait for them:
///    the replica counts only what the syncs report, and a sync of a write
///    holds the records before it.
/// 3. Sends [`Step::sends`].
/// 4. Applies the committed entries up to [`Step::commit`], if any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct Step {
    hard: Option<Hard>,
    snapshot: Option<Snapshot>,
    testimony: Vec<Testimony>,
    writes: Vec<Write>,
    sends: Vec<Outgoing>,
    commit: Option<Index>,
}

impl Step {
    /// The term and vote to sync before anything is sent.
    #[must_use]
    pub const fn hard(&self) -> Option<Hard> {
        self.hard
    }

    /// The snapshot to put in place of the log's first entries and sync
    /// before anything is sent.
    #[must_use]
    pub const fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    /// The records of writes on the fast path that the leader appended,
    /// to keep with the writes: a crash must not lose them before the
    /// writes it answered for (see [`Core::accept`](super::Core::accept)).
    #[must_use]
    pub fn testimony(&self) -> &[Testimony] {
        &self.testimony
    }

    /// The writes to the log, in order.
    #[must_use]
    pub fn writes(&self) -> &[Write] {
        &self.writes
    }

    /// The messages to send.
    #[must_use]
    pub fn sends(&self) -> &[Outgoing] {
        &self.sends
    }

    /// How far the log is now committed, if that grew.
    #[must_use]
    pub const fn commit(&self) -> Option<Index> {
        self.commit
    }

    /// Takes the step apart.
    #[must_use]
    pub fn into_parts(self) -> Parts {
        (
            self.hard,
            self.snapshot,
            self.testimony,
            self.writes,
            self.sends,
            self.commit,
        )
    }

    pub(crate) fn put(&mut self, snapshot: Snapshot) {
        self.snapshot = Some(snapshot);
    }

    pub(crate) fn record(&mut self, testimony: Testimony) {
        self.testimony.push(testimony);
    }

    pub(crate) fn write(&mut self, write: Write) {
        self.writes.push(write);
    }

    pub(crate) fn send(&mut self, to: NodeId, message: Message) {
        self.sends.push(Outgoing { to, message });
    }

    /// Closes the step of an event that left the term and vote at `hard`
    /// and the commit index at `commit`, from `before`.
    pub(crate) fn close(mut self, before: (Hard, Index), hard: Hard, commit: Index) -> Self {
        self.hard = (hard != before.0).then_some(hard);
        self.commit = (commit > before.1).then_some(commit);
        self
    }
}
