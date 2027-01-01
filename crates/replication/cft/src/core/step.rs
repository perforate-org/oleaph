//! What happens to a replica, and what it asks its driver to do after each
//! event.

use std::sync::Arc;

use oleaph_consensus::NodeId;

use super::disk::WriteId;
use crate::log::{Base, Entry, Fast, Testimony};
use crate::message::{Ask, Disk, Message, Plea, Voice};
use crate::position::{Incarnation, Index, Position, Term, Time};

/// What happens to a replica.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The driver's clock reads this time.
    Tick(Time),
    /// A message arrived from `from`, which the transport authenticated.
    Received {
        /// The sender.
        from: NodeId,
        /// What it sent.
        message: Message,
    },
    /// The disk holds every write up to this one.
    Synced(WriteId),
}

/// Where [`Core::propose`](super::Core::propose) put a batch of commands.
///
/// They went right after `after`, up to `last`, in `term`. A command
/// commits at its index if the entry committed there is of `term`;
/// otherwise it was lost with its leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proposed {
    term: Term,
    after: Index,
    last: Index,
}

impl Proposed {
    /// Put right after `after`, up to `last`, in `term`.
    pub(crate) const fn new(term: Term, after: Index, last: Index) -> Self {
        Self { term, after, last }
    }

    /// The term the commands were proposed in.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// The index before the first command.
    #[must_use]
    pub const fn after(&self) -> Index {
        self.after
    }

    /// The index of the last command, or `after` for an empty batch.
    #[must_use]
    pub const fn last(&self) -> Index {
        self.last
    }
}

/// What a client asks the leader to append.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Request {
    /// A command, which is done once it commits.
    Command(Arc<[u8]>),
    /// A command that others than the shard act on once it commits: a quorum's
    /// disks hold it then, however the replicas keep their logs.
    Firm(Arc<[u8]>),
    /// A write on the fast path, done once a superquorum witnessed it.
    Fast(Fast),
}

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
    /// crash may lose what it acknowledged, but no change of members and no
    /// [firm](crate::Payload::Firm) command, nor what came before one: these it
    /// syncs at once, and counts only then.
    Loose,
}

/// What a replica knows of what it acknowledged and voted for before it
/// last started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Recall {
    /// All of it.
    Whole,
    /// It crashed while loose and has not caught up with a leader since:
    /// it may have lost entries it acknowledged, so it votes only for a
    /// revival, and stands only for one.
    Forgetful,
    /// Its disk lost entries it held: it may have acknowledged them. It
    /// votes and stands as one that forgot, but a revival takes others
    /// whose disks lost nothing. It is whole again once its disk holds the
    /// log of a leader.
    Damaged,
    /// Its disk held nothing: it may be new, or it may have acknowledged
    /// anything, and voted, before it lost its disk. So nothing it
    /// acknowledges counts, either, until it is whole. It votes for a
    /// replica that founds the shard, and is whole then: it was new.
    #[default]
    Empty,
    /// Its disk held something, of which nothing is left to tell what. It
    /// is as [`Recall::Empty`], but not new.
    Lost,
    /// It founds the shard, or found it empty. It is as if
    /// [`Recall::Empty`] once another leads; as the leader it sends nothing
    /// before its disk holds the first entry of its term, so that while it
    /// founds, nobody acknowledged anything.
    Founding,
}

impl Recall {
    /// Whether it votes for itself, and stands on a quorum's votes.
    pub(crate) const fn stands(self) -> bool {
        matches!(self, Self::Whole | Self::Founding)
    }

    /// Whether its disk lost something, as far as it knows.
    pub(crate) const fn disk(self) -> Disk {
        match self {
            Self::Damaged | Self::Empty | Self::Lost => Disk::Lost,
            Self::Whole | Self::Forgetful | Self::Founding => Disk::Kept,
        }
    }

    /// Whether what it acknowledges counts.
    pub(crate) const fn voice(self) -> Voice {
        match self {
            Self::Empty | Self::Lost | Self::Founding => Voice::Idle,
            Self::Whole | Self::Forgetful | Self::Damaged => Voice::Counts,
        }
    }

    /// Whether it votes for a candidate that asks for `plea`, in
    /// `incarnation`.
    const fn grants(self, incarnation: Incarnation, plea: Plea) -> bool {
        match (plea, self) {
            (Plea::Revive(Some(named)), _) | (Plea::Found(Some(named)), Self::Empty) => {
                named.get() == incarnation.get()
            }
            (Plea::Revive(None), _) => false,
            (Plea::Vote | Plea::Handed | Plea::Found(_), _) => matches!(self, Self::Whole),
        }
    }

    /// As it is once it follows a leader.
    pub(crate) const fn following(self) -> Self {
        match self {
            Self::Founding => Self::Empty,
            Self::Whole | Self::Forgetful | Self::Damaged | Self::Empty | Self::Lost => self,
        }
    }

    /// As it is after it stopped without syncing its log, which it kept as
    /// `keeping` says.
    pub(crate) const fn crashed(self, keeping: Keeping) -> Self {
        match (self, keeping) {
            (Self::Whole, Keeping::Loose) => Self::Forgetful,
            _ => self,
        }
    }
}

/// A vote: whom a replica voted for, in the incarnation that one asked in.
///
/// A candidate that lost its disk may stand in the same term again, and
/// lead it twice: it is another one then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ballot {
    candidate: NodeId,
    incarnation: Incarnation,
}

impl Ballot {
    /// A vote for `candidate`, which asked in `incarnation`.
    #[must_use]
    pub const fn new(candidate: NodeId, incarnation: Incarnation) -> Self {
        Self {
            candidate,
            incarnation,
        }
    }

    /// Whom it is for.
    #[must_use]
    pub const fn candidate(self) -> NodeId {
        self.candidate
    }

    /// The incarnation that one asked in.
    #[must_use]
    pub const fn incarnation(self) -> Incarnation {
        self.incarnation
    }
}

/// What a replica must not forget across a crash, besides its log.
///
/// That is its term, whom it voted for in it, how it keeps its log, what it recalls,
/// its incarnation, where its log ended when it last dropped it, the change it did so for,
/// and how far it took the log of others before its own counted.
///
/// The default is that of a replica whose disk held nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hard {
    term: Term,
    vote: Option<Ballot>,
    keeping: Keeping,
    recall: Recall,
    incarnation: Incarnation,
    ended: Position,
    left: Index,
    renewed: Index,
}

impl Hard {
    /// In `term`, having voted for `vote`, its log synced and whole.
    #[must_use]
    pub const fn new(term: Term, vote: Option<Ballot>) -> Self {
        Self {
            term,
            vote,
            keeping: Keeping::Synced,
            recall: Recall::Whole,
            incarnation: Incarnation::new(0),
            ended: Position::ORIGIN,
            left: Index::ZERO,
            renewed: Index::ZERO,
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

    /// As it is, but having given up a log that ended at `last`, for
    /// another or for none: it votes as if it held the longer of that and
    /// the one it gave up before.
    #[must_use]
    pub fn gave_up(self, last: Position) -> Self {
        let ended = if last.covers(self.ended) {
            last
        } else {
            self.ended
        };
        Self { ended, ..self }
    }

    /// As it is, but having dropped its log over the change at `left`.
    #[must_use]
    pub const fn left_at(self, left: Index) -> Self {
        Self { left, ..self }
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

    /// As it is, but having lost what its disk held, or been empty, and
    /// whole since its disk held the log of a leader up to `renewed`.
    #[must_use]
    pub const fn renewed_at(self, renewed: Index) -> Self {
        Self { renewed, ..self }
    }

    /// Whether it differs from `before` only in what it regained: it
    /// recalls all, or counts its disk again. A crash that loses such a
    /// record finds the replica as it was before, with what its disk holds
    /// since, and what it does then is safe with less.
    fn regained(self, before: Self) -> bool {
        self.kept(before.keeping, before.recall)
            .renewed_at(before.renewed)
            == before
            && (self.recall == before.recall || self.recall == Recall::Whole)
            && (self.keeping == before.keeping || self.keeping == Keeping::Synced)
    }

    /// As it starts again after a crash. One that kept its log loose may
    /// have lost entries it acknowledged: it forgot, and starts a new
    /// incarnation.
    pub(crate) const fn restarted(self) -> Self {
        let recall = self.recall.crashed(self.keeping);
        match self.keeping {
            Keeping::Loose => self
                .kept(self.keeping, recall)
                .incarnated(self.incarnation.unnamed()),
            Keeping::Synced => self,
        }
    }

    /// As it is once its disk lost entries it held: in a new incarnation,
    /// and damaged, unless nothing it acknowledged counted yet.
    #[must_use]
    pub const fn damaged(self) -> Self {
        let recall = match self.recall {
            Recall::Whole | Recall::Forgetful | Recall::Damaged => Recall::Damaged,
            Recall::Empty | Recall::Lost | Recall::Founding => Recall::Lost,
        };
        self.kept(self.keeping, recall)
            .incarnated(self.incarnation.unnamed())
    }

    /// As it is once its operator gives up what its disk lost: it votes and
    /// counts again with what it has left, as one that only forgot. It may
    /// have voted in terms it does not remember, so it goes on in one far
    /// past any that elections since could have reached.
    #[must_use]
    pub const fn forfeiting(self) -> Self {
        const PAST: u64 = 1 << 32;
        let term = Term::new(self.term.get().saturating_add(PAST));
        self.voted(term, None)
            .kept(self.keeping, Recall::Forgetful)
            .incarnated(self.incarnation.unnamed())
    }

    /// Whether it would vote for the candidate that asks for `plea`, which
    /// names no incarnation yet.
    pub(crate) const fn would(self, plea: Plea) -> bool {
        let plea = match plea {
            Plea::Found(_) => Plea::Found(Some(self.incarnation)),
            Plea::Vote | Plea::Revive(_) | Plea::Handed => plea,
        };
        self.recall.grants(self.incarnation, plea)
    }

    /// As it is once it votes for `from`, which asks `ask`, if it may: once
    /// a term, and as what it recalls lets it.
    pub(crate) fn grants(self, from: NodeId, ask: &Ask) -> Option<Self> {
        let ballot = Ballot::new(from, ask.incarnation());
        let free = self.vote.is_none_or(|vote| vote == ballot);
        let grants =
            ask.term() == self.term && free && self.recall.grants(self.incarnation, ask.plea());
        grants.then(|| self.voted(self.term, Some(ballot)))
    }

    /// The incarnation it goes on in, once a leader named it `named`. An
    /// empty one takes the one after it, which no leader heard of: it may
    /// have been in the one named before it lost its disk.
    pub(crate) const fn renamed(self, named: Incarnation) -> Incarnation {
        if named.get() <= self.incarnation.get() {
            return self.incarnation;
        }
        match self.recall.voice() {
            Voice::Idle => named.next(),
            Voice::Counts => named,
        }
    }

    /// As it is, but in `term` having voted for `vote`.
    pub(crate) const fn voted(self, term: Term, vote: Option<Ballot>) -> Self {
        Self { term, vote, ..self }
    }

    /// The term.
    #[must_use]
    pub const fn term(self) -> Term {
        self.term
    }

    /// The vote cast in it.
    #[must_use]
    pub const fn vote(self) -> Option<Ballot> {
        self.vote
    }

    /// How it keeps its log.
    #[must_use]
    pub const fn keeping(self) -> Keeping {
        self.keeping
    }

    /// What it knows of what it acknowledged.
    #[must_use]
    pub const fn recall(self) -> Recall {
        self.recall
    }

    /// Its incarnation: it starts a new one when it crashes while loose,
    /// loses entries, or drops its log.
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

    /// How far its log went when it was whole for the first time since its
    /// disk was empty or lost something, [`Index::ZERO`] if it never was.
    /// What it applies up to there it may have applied before.
    #[must_use]
    pub const fn renewed(self) -> Index {
        self.renewed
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

    /// Whether the replica counts it only once it is durable, however it
    /// keeps its log.
    pub(crate) fn is_firm(&self) -> bool {
        self.entries.iter().any(Entry::is_firm)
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

/// How long a replica waits for its disk before it goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Until {
    /// Until the write is queued. A snapshot of its own machine rests on the
    /// machine's image, which is durable: the journal may hold the entries
    /// a while longer. What a replica regained it may regain again. The
    /// disk's thread itself has such writes made, so it must not wait for
    /// itself.
    #[default]
    Queued,
    /// Until it is durable: a term, a vote, or a leader's snapshot, which
    /// the replica tells others of.
    Durable,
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
    until: Until,
    snapshot: Option<Snapshot>,
    testimony: Vec<Testimony>,
    writes: Vec<Write>,
    sends: Vec<Outgoing>,
    commit: Option<Index>,
}

impl Step {
    /// The term and vote, to sync before anything is sent if
    /// [`Step::until`] says so.
    #[must_use]
    pub const fn hard(&self) -> Option<Hard> {
        self.hard
    }

    /// How long the messages wait for the disk to hold [`Step::hard`].
    #[must_use]
    pub const fn until(&self) -> Until {
        self.until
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
        if !hard.regained(before.0) {
            self.until = Until::Durable;
        }
        self.commit = (commit > before.1).then_some(commit);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{Hard, Keeping, Recall, Step, Until};
    use crate::position::{Index, Position, Term};

    /// What a step from `before` to `after` waits for.
    fn until(before: Hard, after: Hard) -> Until {
        let step = Step::default();
        step.close((before, Index::ZERO), after, Index::ZERO)
            .until()
    }

    #[test]
    fn a_step_waits_for_what_it_changed_unless_it_only_regained_something() {
        let hard = Hard::new(Term::new(3), None);
        let of = |keeping, recall| hard.kept(keeping, recall);
        let damaged = of(Keeping::Loose, Recall::Damaged);
        assert_eq!(until(hard, hard), Until::Queued, "nothing changed");
        for (regained, what) in [
            (of(Keeping::Synced, Recall::Damaged), "its disk counts"),
            (
                of(Keeping::Loose, Recall::Whole).renewed_at(Index::new(5)),
                "it is whole",
            ),
        ] {
            assert_eq!(until(damaged, regained), Until::Queued, "{what}");
            assert_eq!(until(regained, damaged), Until::Durable, "not: {what}");
        }
        for (changed, what) in [
            (Hard::new(Term::new(4), None), "its term"),
            (of(Keeping::Loose, Recall::Whole), "its memory counts"),
            (of(Keeping::Synced, Recall::Lost), "it lost its log"),
        ] {
            assert_eq!(until(hard, changed), Until::Durable, "{what}");
        }
    }

    #[test]
    fn a_replica_that_dropped_its_log_knows_where_and_over_what() {
        let ended = Position::new(Index::new(7), Term::new(2));
        let hard = Hard::new(Term::new(3), None).dropped(ended, Index::new(6));
        assert_eq!((hard.ended(), hard.left()), (ended, Index::new(6)));
        assert_eq!(hard.term(), Term::new(3), "it votes as before");
    }
}
