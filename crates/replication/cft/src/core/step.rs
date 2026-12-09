//! What a replica asks its driver to do after each event.

use oleaph_consensus::NodeId;

use super::disk::WriteId;
use crate::log::Entry;
use crate::message::Message;
use crate::position::{Index, Term};

/// What a replica must not forget across a crash, besides its log: its
/// term, and whom it voted for in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hard {
    term: Term,
    vote: Option<NodeId>,
}

impl Hard {
    /// In `term`, having voted for `vote`.
    #[must_use]
    pub const fn new(term: Term, vote: Option<NodeId>) -> Self {
        Self { term, vote }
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
}

/// What the driver does after an event, in this order:
///
/// 1. Writes [`Step::hard`], if any, and syncs it: no message may leave
///    before the term and the vote it rests on are on disk.
/// 2. Hands [`Step::writes`] to the log on disk, in order, and reports
///    each sync with [`Event::Synced`](super::Event::Synced). It need not
///    wait for them: the replica counts only what the syncs report.
/// 3. Sends [`Step::sends`].
/// 4. Applies the committed entries up to [`Step::commit`], if any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct Step {
    hard: Option<Hard>,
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
    pub fn into_parts(self) -> (Option<Hard>, Vec<Write>, Vec<Outgoing>, Option<Index>) {
        (self.hard, self.writes, self.sends, self.commit)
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
