//! A replica at work: a [`Core`] that the threads which bring it work
//! drive themselves.
//!
//! - No thread of its own steps the core. A thread that brings a message
//!   or a finished sync takes the core's lock and carries the step out
//!   itself: messages go to the [`Link`], writes to the disk's thread,
//!   committed commands to the [`Machine`]. A message thus costs no hand
//!   over to another thread, which is most of what a write waits for
//!   besides the disks.
//! - A proposal joins a queue; whichever thread holds the core next takes
//!   the whole queue as one batch, so a burst of proposals costs one
//!   message per follower. A thread that finds the core free takes the
//!   queue itself, and one that releases the core looks at the queue again.
//! - The disk's thread writes whatever writes queued up while it synced
//!   last, syncs them with one `fdatasync` (one signature on a signed
//!   journal) and reports the last of them to the core.
//! - A ticker tells the core the time twice a heartbeat.
//! - Once a commit lets it, the core goes on with a change of members by
//!   itself ([`Core::settle`]).
//! - Once enough entries are applied past the snapshot ([`Compaction`]),
//!   the machine takes an [`Image`] and the core a snapshot in place of
//!   those entries. A leader offers its image to a follower behind its
//!   log, which fetches the chunks it lacks and hands the snapshot to its
//!   core once its machine took the image ([`crate::image`]).
//!
//! The core never waits for the disk, except for a new term or vote, which
//! must be durable before any message that rests on it leaves. So the
//! leader's sync runs beside its followers' syncs.
//!
//! A node started with [`Node::paced`] has no threads: whoever holds its
//! [`Pace`] tells it the time and syncs its disk, and the threads that hand
//! it work are the caller's own. A simulation thus runs replicas on one
//! thread, in an order of its choosing, against a clock of its own. A
//! [`Ticket`] is a future as well, for a task to await.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use oleaph_consensus::NodeId;

use oleaph_codec::DecodeError;
use oleaph_wal::Protection;

use crate::core::{
    ChangeError, Config, Core, Event, FoundError, HandError, Keeping, NotLeader, Proposed, Request,
    Snapshot, Sprout, Step, Time, Witnessed, Write, WriteId,
};
use crate::image::{Assembled, Assembly, Held, Image, Imaged, Imaging, Named, Stage, Transfer};
use crate::journal::{Journal, JournalError, Record, Recovered};
use crate::log::{Base, Fast, FastId, Payload, Testimony};
use crate::members::{Edit, Members};
use crate::message::Message;
use crate::position::{Index, Position, Term};

use self::answer::{Answer, Lookout};
pub use self::answer::{Ticket, Waiting};
pub use self::compaction::Compaction;
use self::disk::{Disk, Restart, Told, Until};
use self::imager::{Busy, Handed, Imager};
use self::reads::Reads;
use self::status::Published;
pub use self::status::Status;
pub use self::trail::{Trail, Trailed};

mod answer;
mod compaction;
mod disk;
mod imager;
mod reads;
mod status;
mod trail;

/// How long after it last asked for chunks of an image a replica is still
/// taken to fetch it, in milliseconds: it asks again well before.
const FETCHES: u64 = 2_000;

/// Carries messages to the other replicas of the shard.
///
/// A replica calls its link while it holds its core, so a link hands
/// messages on (to a socket, a queue) and never into another replica's
/// [`Handle`] on the same thread: two replicas sending to each other would
/// each wait for the other's core.
pub trait Link: Send + 'static {
    /// Queues `mail` for `to`.
    fn send(&mut self, to: NodeId, mail: Mail);

    /// Sends everything queued. Called before the core's lock is let go.
    fn flush(&mut self);
}

/// What replicas send each other: a core's message, or part of an
/// image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mail {
    /// For the core.
    Core(Message),
    /// For the replica's image of its machine.
    Image(Transfer),
}

impl Mail {
    /// Appends its binary form to `out`.
    ///
    /// # Errors
    ///
    /// When it is too long to encode ([`Message::encode`],
    /// [`Transfer::encode`]).
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Core(message) => message.encode(out),
            Self::Image(transfer) => transfer.encode(out),
        }
    }

    /// Reads mail that takes up all of `bytes`.
    ///
    /// # Errors
    ///
    /// As [`Message::decode`] and [`Transfer::decode`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        match bytes.first() {
            Some(&tag) if Transfer::tags(tag) => Transfer::decode(bytes).map(Self::Image),
            _ => Message::decode(bytes).map(Self::Core),
        }
    }
}

impl From<Message> for Mail {
    fn from(message: Message) -> Self {
        Self::Core(message)
    }
}

/// The state machine the committed commands go to, in log order.
pub trait Machine: Send + 'static {
    /// What applying a command gives its proposer.
    type Output: Send + 'static;
    /// Its state, as a snapshot keeps it and a leader sends it.
    type Image: Image;
    /// A state a leader's image goes into.
    type Stage: Stage;
    /// An image it takes outside the replica's lock.
    type Imaging: Imaging<Image = Self::Image>;

    /// Learns that the entries from now on are of `term`, and those before
    /// of an earlier one. It may be told so again once it started anew.
    fn enter(&mut self, _term: Term) {}

    /// Applies the command committed at `index`. The replica that
    /// proposed it hands its proposer what it gives.
    fn apply(&mut self, index: Index, command: &[u8]) -> Self::Output;

    /// Applies the write `fast` on the fast path, committed at `index`,
    /// as [`Machine::apply`] does a command, unless its state holds the
    /// write already: a new leader may take back a write that its
    /// snapshot alone holds, which commits it again, or one its gateway
    /// gave up on before it sent a write applied since. It keeps the ids
    /// it applied and those given up on, by gateway, in its state.
    fn apply_fast(&mut self, index: Index, fast: &Fast) -> Self::Output;

    /// Learns that this replica proposed the command it applied last, and
    /// is about to hand its proposer what it gave. It is told of each
    /// such command in log order, before it applies another; of a command
    /// that another replica proposed, or that this one took from its
    /// journal as it started, it is not. A machine that does something in
    /// the world outside does it here, so that one replica does it, once.
    fn proposed_here(&mut self) {}

    /// Holds the write `id` on the fast path, which a leader dropped at
    /// `index`, without applying it: it never applies it from then on.
    fn withhold(&mut self, index: Index, id: FastId);

    /// Whether its state holds the write `id` on the fast path: once it
    /// does, a witness forgets its record of it, which a snapshot it took
    /// from a leader may hold.
    fn holds(&self, id: FastId) -> bool;

    /// How far its state holds the log: the last index it applied a
    /// command at, or took or restored an image at, whichever is later. A
    /// replica that starts goes on applying after it, so it is never
    /// before the journal's snapshot: the machine keeps its last image
    /// durable.
    fn applied(&self) -> Index;

    /// Its state now, which holds the log up to `at`. It keeps the image
    /// durable until it takes the next one, since the journal drops the
    /// entries the image holds.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn image(&mut self, at: Index) -> io::Result<Self::Image>;

    /// Starts an image of its state, which holds the log up to `at`, to
    /// take outside the replica's lock while it goes on applying: as
    /// [`Machine::image`] does, but where the image costs about as much
    /// as the state is large, the replica need not wait for it. A machine
    /// whose images are cheap takes it here ([`Ready`](crate::Ready)).
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn hold(&mut self, at: Index) -> io::Result<Self::Imaging>;

    /// An empty state to put a leader's image in.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn stage(&mut self) -> io::Result<Self::Stage>;

    /// Takes `stage`, which holds every command up to `at`, in place of
    /// its state, durably: as [`Machine::image`] keeps an image.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn restore(&mut self, stage: Self::Stage, at: Index) -> io::Result<()>;
}

/// What became of a proposed command or change of members, where a
/// command's machine gives `O` for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome<O = ()> {
    /// The command committed at this index, and the machine applied it,
    /// which gave this.
    Applied(Index, O),
    /// The founding entry or the change committed at this index.
    Committed(Index),
    /// Another leader's entry committed where it was: it will never
    /// commit.
    Lost,
    /// This replica does not lead its term.
    Refused(NotLeader),
    /// The leader made no change of members.
    Declined(ChangeError),
    /// This replica founded no shard.
    NotFounded(FoundError),
    /// This replica stopped leading before it learned what became of it,
    /// and may never learn it: it was left out of the members, or knew of
    /// no leader for long. It may commit or not.
    Unknown,
    /// The leader appended the command at this place in its log, in its
    /// term, in memory: see [`Handle::append`].
    Appended(Position),
    /// A read may go to the machine: when it was asked, this replica led
    /// and no other leader could have committed anything, and its machine
    /// has applied the log up to this index, which holds every write
    /// committed before.
    Readable(Index),
}

/// Why a replica stopped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Stopped {
    /// Its journal failed: it cannot promise anything it has not synced.
    #[error("the journal failed: {0}")]
    Journal(#[from] JournalError),
    /// The disk's thread ended before the replica did.
    #[error("the disk's thread ended")]
    DiskLost,
    /// A thread panicked, maybe while it held the core.
    #[error("a thread of the replica panicked")]
    Panicked,
    /// The machine failed to take, stage or restore an image.
    #[error("the machine failed: {0}")]
    Machine(#[source] io::Error),
    /// The machine holds less than the journal's snapshot, which dropped
    /// the entries between.
    #[error("the machine holds the log up to {machine}, short of the snapshot at {snapshot}")]
    Behind {
        /// Where the machine's state ends.
        machine: Index,
        /// Where the journal's snapshot ends.
        snapshot: Index,
    },
    /// The members left it out, as their leader said, and it dropped its
    /// log: its journal holds only what it must not forget. The driver of
    /// its machine removes the machine's state, and opens the replica
    /// again once mail comes for it.
    #[error("the members left the replica out")]
    Dropped,
}

/// How often a replica syncs its journal, and so what it counts as held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Syncs {
    /// After each write, before it counts it: an entry a quorum holds is
    /// on a quorum's disks ([`Keeping::Synced`]).
    #[default]
    EachWrite,
    /// At most this long after a write: it counts its log in memory, and
    /// an entry a quorum holds may be on no disk yet ([`Keeping::Loose`]).
    Every(Duration),
}

/// Hands proposals and messages to a running replica whose machine
/// gives `O` for a command. Cheap to clone.
pub struct Handle<O = ()>(Arc<dyn Inbox<O>>);

impl<O> Clone for Handle<O> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<O> std::fmt::Debug for Handle<O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handle")
    }
}

impl<O> Handle<O> {
    /// Proposes `command`. The ticket tells what became of it.
    pub fn propose(&self, command: impl Into<Arc<[u8]>>) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        // A stopped replica drops `answer`, which the ticket reports.
        self.0
            .propose(Request::Command(command.into()), Awaits::Applied(answer));
        ticket
    }

    /// Proposes `command`, which may change whether the commands after
    /// it apply (a command that writes may not, once it does): as
    /// [`Handle::propose`], and [`Handle::append`] answers none after it
    /// early until the machine applied it.
    pub fn fence(&self, command: impl Into<Arc<[u8]>>) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0
            .propose(Request::Command(command.into()), Awaits::Fence(answer));
        ticket
    }

    /// Proposes `command`, which the caller found would apply to the
    /// machine as it applied the log up to `checked`. It answers
    /// [`Outcome::Appended`] as soon as this replica, the leader, appended
    /// it to its log in memory, if nothing between `checked` and it could
    /// change that: the leader's term began at or before `checked`, and
    /// no fence (see [`Handle::fence`]) sits after `checked`. Otherwise
    /// it answers as [`Handle::propose`]. Nothing tells whether a command
    /// answered as appended commits: a leader that crashes or loses its
    /// lead first may lose it.
    pub fn append(&self, command: impl Into<Arc<[u8]>>, checked: Index) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.propose(
            Request::Command(command.into()),
            Awaits::Appended(answer, checked),
        );
        ticket
    }

    /// As the leader, appends `fast`, a write on the fast path, which the
    /// caller found would apply to the machine as it applied the log up to
    /// `checked`, and records it as a witness in its term: it answers as
    /// [`Handle::append`] does, once its disk holds the entry and the
    /// record, if no change of members is under way. The write is done once it answered
    /// [`Outcome::Appended`] and a superquorum of replicas, this one among
    /// them, witnessed it in the term it names (see [`Handle::witness`]);
    /// otherwise once it applied.
    pub fn accept(&self, fast: Fast, checked: Index) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0
            .propose(Request::Fast(fast), Awaits::Held(answer, checked));
        ticket
    }

    /// As the leader, appends `fast`, a write on the fast path, as
    /// [`Handle::accept`] does, but answers once the machine applied it:
    /// the caller found it may not apply as the writer asked, so it is
    /// not done before.
    pub fn settle(&self, fast: Fast) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.propose(Request::Fast(fast), Awaits::Applied(answer));
        ticket
    }

    /// As a witness, records `fast`, a write on the fast path, unless it
    /// holds another write of one of its keys (see [`Core::witness`]). The
    /// ticket answers once its disk holds the record.
    pub fn witness(&self, fast: Fast) -> Ticket<Witnessed> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.witness(fast, answer);
        ticket
    }

    /// As the leader, hands its lead to the voter `to` (see
    /// [`Core::hand_over`]). The ticket answers once the core took it up:
    /// `to` leads the next term once it catches up and is elected.
    pub fn hand_over(&self, to: NodeId) -> Ticket<Result<(), HandError>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.give_lead(to, answer);
        ticket
    }

    /// Founds a new shard with the voters `voters` (see [`Core::found`]):
    /// call it on one replica of the shard, once, whose machine holds the
    /// shard's first state. The ticket answers once the founding entry
    /// commits, which takes this replica's election and a quorum of
    /// voters that took its first entries.
    pub fn found(&self, voters: BTreeSet<NodeId>) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.found(voters, answer);
        ticket
    }

    /// Changes the members to the voters `voters` and the learners
    /// `learners` (see [`Core::change`]). The ticket answers once the
    /// change's first entry commits; a change of voters then goes on to
    /// the new voters alone by itself.
    pub fn change(
        &self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
    ) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.change(voters, learners, answer);
        ticket
    }

    /// Makes `edit` to the members as its log names them when the edit
    /// reaches the core, once the change under way, if any, is over: as
    /// [`Handle::change`] to those voters and learners.
    pub fn edit(&self, edit: Edit) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.edit(edit, answer);
        ticket
    }

    /// Syncs its journal as `syncs` says from now on (see
    /// [`Core::keep`]).
    pub fn keep(&self, syncs: Syncs) {
        self.0.keep(syncs);
    }

    /// Protects the records its journal writes from now on as
    /// `protection` says. A journal not opened
    /// [`Integrity::Keyed`](oleaph_wal::Integrity::Keyed) that is asked to
    /// change fails, and stops the replica.
    pub fn protect(&self, protection: Protection) {
        self.0.protect(protection);
    }

    /// Puts a snapshot in place of the entries applied, however few they
    /// are, as [`Compaction`] would once they are enough. It does nothing
    /// while the replica takes an image already, or its disk lags behind.
    pub fn compact(&self) {
        self.0.compact();
    }

    /// As [`Handle::compact`], but even if its last snapshot holds every
    /// entry it applied: its machine is to put its state somewhere else. It
    /// does nothing while another replica fetches the last, unless much was
    /// logged since.
    pub fn renew(&self) {
        self.0.renew();
    }

    /// Asks to read from this replica's machine. The ticket answers
    /// [`Outcome::Readable`] once the machine holds every write committed
    /// before the ask, and every write it answered as appended in its
    /// term (see [`Handle::append`]), so that a read of it then is
    /// linearizable and sees those writes; or
    /// [`Outcome::Refused`] when this replica does not lead. A leader that
    /// is not sure yet that it is the only one (see [`Core::read`]) waits
    /// until it is, or until it steps down.
    pub fn read(&self) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.read(answer);
        ticket
    }

    /// Asks to read as [`Handle::read`] does, once the machine also applied
    /// every command proposed here before the ask that its log took: none
    /// of them applies later.
    pub fn read_through(&self) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.read_through(answer);
        ticket
    }

    /// The leader of its term, once this replica knows one: at once if
    /// it knows one now, else once it learns of one or leads itself. A
    /// replica that stops first drops the ticket unanswered.
    pub fn led(&self) -> Ticket<NodeId> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.led(None, answer);
        ticket
    }

    /// As [`Handle::led`], but a leader other than `gone`: one that this
    /// replica learns of once it gave up on `gone`, say because it
    /// stopped.
    pub fn led_besides(&self, gone: NodeId) -> Ticket<NodeId> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.led(Some(gone), answer);
        ticket
    }

    /// Where it stands once that differs from `seen`: at once if it does
    /// now. A replica that stops first drops the ticket unanswered.
    pub fn changed(&self, seen: &Status) -> Ticket<Status> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0.changed(seen.clone(), answer);
        ticket
    }

    /// Hands it mail `from` another replica. A stopped replica drops it,
    /// as the network may. So does every replica a bare snapshot, which
    /// comes as its image's offer.
    pub fn deliver(&self, from: NodeId, mail: Mail) {
        self.0.deliver(from, mail);
    }

    /// Where it stands now, or `None` once it stopped.
    #[must_use]
    pub fn status(&self) -> Option<Status> {
        self.0.status()
    }

    /// The members its log's last change names, or `None` once it
    /// stopped. Unlike [`Handle::status`], this never waits for the core:
    /// it is what the core published when it last let go.
    #[must_use]
    pub fn members(&self) -> Option<Arc<Members>> {
        self.0.members()
    }

    /// Asks the shard's members, those its log names and `others`, whether
    /// they still name it. If their leader says that they do not, it drops
    /// its log and stops: see [`Handle::dropped`].
    pub fn inquire(&self, others: BTreeSet<NodeId>) {
        self.0.inquire(others);
    }

    /// Whether it stopped as it dropped its log ([`Stopped::Dropped`]).
    #[must_use]
    pub fn dropped(&self) -> bool {
        self.0.dropped()
    }

    /// Whether it still runs: unlike [`Handle::status`], this never waits
    /// for the core.
    #[must_use]
    pub fn runs(&self) -> bool {
        self.0.runs()
    }
}

/// The way an outcome goes back to whoever waits for it.
type Reply<O> = Answer<Outcome<O>>;

/// How long a proposer waits for its answer.
enum Awaits<O> {
    /// Until the machine applied its command.
    Applied(Reply<O>),
    /// Until the machine applied its command, which is a fence.
    Fence(Reply<O>),
    /// Until the leader appended it, if the machine as it applied the
    /// log up to this index tells what becomes of it.
    Appended(Reply<O>, Index),
    /// As [`Awaits::Appended`], until the leader's disk holds it too.
    Held(Reply<O>, Index),
}

impl<O> Awaits<O> {
    /// Its answer, however long it waits.
    fn answer(self) -> Reply<O> {
        match self {
            Self::Applied(answer)
            | Self::Fence(answer)
            | Self::Appended(answer, _)
            | Self::Held(answer, _) => answer,
        }
    }
}

/// What a [`Handle`] reaches, whatever the link and machine.
trait Inbox<O>: Send + Sync {
    fn propose(&self, request: Request, awaits: Awaits<O>);
    fn witness(&self, fast: Fast, answer: Answer<Witnessed>);
    fn found(&self, voters: BTreeSet<NodeId>, answer: Reply<O>);
    fn change(&self, voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>, answer: Reply<O>);
    fn edit(&self, edit: Edit, answer: Reply<O>);
    fn give_lead(&self, to: NodeId, answer: Answer<Result<(), HandError>>);
    fn led(&self, besides: Option<NodeId>, answer: Answer<NodeId>);
    fn changed(&self, seen: Status, answer: Answer<Status>);
    fn read(&self, answer: Reply<O>);
    fn read_through(&self, answer: Reply<O>);
    fn keep(&self, syncs: Syncs);
    fn protect(&self, protection: Protection);
    fn compact(&self);
    fn renew(&self);
    fn deliver(&self, from: NodeId, mail: Mail);
    fn inquire(&self, others: BTreeSet<NodeId>);
    fn status(&self) -> Option<Status>;
    fn members(&self) -> Option<Arc<Members>>;
    /// How tasks that await its answers wait.
    fn lookout(&self) -> &Lookout;
    fn runs(&self) -> bool;
    fn dropped(&self) -> bool;
    /// Stops taking work and lets the disk's thread go.
    fn close(&self);
    /// The first failure that stopped it, if one did.
    fn failure(&self) -> Option<Stopped>;
}

/// The clock a replica reads: the moment now, from any origin.
pub trait Clock: Send + 'static {
    /// The moment now.
    fn now(&self) -> Time;
}

/// The machine's monotonic clock, from the moment the replica started.
#[derive(Debug, Clone, Copy)]
pub struct Wall(Instant);

impl Wall {
    /// A clock whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Default for Wall {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for Wall {
    fn now(&self) -> Time {
        let elapsed = self.0.elapsed().as_millis();
        Time::from_millis(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

/// What a replica starts from: its configuration, its journal and what
/// it recovered, the link to the others, its machine, and when it takes
/// snapshots.
#[derive(Debug)]
pub struct Start<L, M> {
    config: Config,
    journal: (Journal, Recovered),
    link: L,
    machine: M,
    compaction: Compaction,
    trail: Option<Trail>,
    waiting: Waiting,
    sprout: Option<Sprout>,
}

impl<L, M> Start<L, M> {
    /// The replica of `config` with the journal that held `journal`'s
    /// records, reaching the others through `link` and applying to
    /// `machine`. It takes a snapshot only when a follower needs one.
    #[must_use]
    pub const fn new(config: Config, journal: (Journal, Recovered), link: L, machine: M) -> Self {
        Self {
            config,
            journal,
            link,
            machine,
            compaction: Compaction::never(),
            trail: None,
            waiting: Waiting::Asleep,
            sprout: None,
        }
    }

    /// It starts from the seed of a new shard, for the first time, and
    /// does as `sprout` says at once (see [`Core::sprout`]).
    #[must_use]
    pub const fn sprouting(mut self, sprout: Sprout) -> Self {
        self.sprout = Some(sprout);
        self
    }

    /// It takes snapshots as `compaction` says.
    #[must_use]
    pub const fn compaction(mut self, compaction: Compaction) -> Self {
        self.compaction = compaction;
        self
    }

    /// It keeps what it applies in `trail`.
    #[must_use]
    pub fn trailing(mut self, trail: Trail) -> Self {
        self.trail = Some(trail);
        self
    }

    /// Tasks that await its answers wait as `waiting` says.
    #[must_use]
    pub const fn waiting(mut self, waiting: Waiting) -> Self {
        self.waiting = waiting;
        self
    }
}

/// A running replica whose machine gives `O` for a command. Dropping it
/// stops it.
#[derive(Debug)]
pub struct Node<O = ()> {
    handle: Handle<O>,
    run: Run,
}

/// How a node runs.
#[derive(Debug)]
enum Run {
    /// On threads of its own.
    Threads(Threads),
    /// As its [`Pace`] says.
    Paced,
    /// It stopped.
    Over,
}

#[derive(Debug)]
struct Threads {
    disk: JoinHandle<Result<(), JournalError>>,
    imager: JoinHandle<()>,
    ticker: JoinHandle<()>,
    /// Dropping it wakes the ticker to end.
    ring: Sender<()>,
}

/// Paces a replica that runs on no threads of its own.
///
/// Whoever holds it tells the replica the time and syncs its disk, as a
/// simulation does with a clock and disks of its own. Every call does its
/// work before it returns.
#[derive(Clone)]
pub struct Pace(Arc<dyn Paced>);

impl std::fmt::Debug for Pace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pace")
    }
}

impl Pace {
    /// Tells the replica its clock's time. Call it every
    /// [`Config::pulse`] or so, as a node's ticker does.
    pub fn tick(&self) {
        self.0.tick();
    }

    /// Syncs every write the replica queued, and tells its core.
    pub fn sync(&self) {
        self.0.sync();
    }

    /// Stops the replica as a crash would: what it did not sync is lost.
    /// Its handle takes no more work.
    pub fn crash(&self) {
        self.0.crash();
    }
}

/// What a [`Pace`] reaches, whatever the link and machine.
trait Paced: Send + Sync {
    fn tick(&self);
    fn sync(&self);
    fn crash(&self);
}

impl<O: Send + 'static> Node<O> {
    /// Starts the replica of `parts` from what its journal held and what
    /// its machine holds, on threads of its own: a ticker, one that syncs
    /// the journal, and one that takes the machine's images.
    ///
    /// # Errors
    ///
    /// [`Stopped::Behind`] when the machine holds less than the journal's
    /// snapshot.
    pub fn start<L: Link, M: Machine<Output = O>>(start: Start<L, M>) -> Result<Self, Stopped> {
        let pulse = start.config.pulse();
        let (jobs, queue) = disk::way();
        let (hand, handed) = mpsc::channel();
        let way = Imager::Thread(Some(hand), Busy::Idle);
        let (journal, shared) = Shared::new(start, Box::new(Wall::new()), way, |journal| {
            (Disk::Thread(Some(jobs)), Some(journal))
        })?;
        let disk = {
            let shared = Arc::clone(&shared);
            let journal = journal.ok_or(Stopped::DiskLost)?;
            thread::spawn(move || disk::sync(journal, queue, &*shared))
        };
        let imager = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || imager::serve(&handed, |imaged| shared.imaged(imaged)))
        };
        let (ring, bell) = mpsc::channel::<()>();
        let ticker = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || tick(&bell, pulse, &shared))
        };
        Ok(Self {
            handle: Handle(shared),
            run: Run::Threads(Threads {
                disk,
                imager,
                ticker,
                ring,
            }),
        })
    }

    /// Starts the replica of `parts` as [`Node::start`] does, but on no
    /// threads of its own: it reads `clock`, and the [`Pace`] tells it
    /// when to look at the clock and to sync its journal.
    ///
    /// # Errors
    ///
    /// As [`Node::start`].
    pub fn paced<L: Link, M: Machine<Output = O>>(
        start: Start<L, M>,
        clock: impl Clock,
    ) -> Result<(Self, Pace), Stopped> {
        let (_, shared) = Shared::new(start, Box::new(clock), Imager::AtOnce, |journal| {
            (Disk::paced(journal), None)
        })?;
        let paced: Arc<dyn Paced> = Arc::<Shared<L, M>>::clone(&shared);
        let pace = Pace(paced);
        Ok((
            Self {
                handle: Handle(shared),
                run: Run::Paced,
            },
            pace,
        ))
    }

    /// A handle to give proposals and messages to.
    #[must_use]
    pub fn handle(&self) -> Handle<O> {
        self.handle.clone()
    }

    /// Stops the replica, syncs what it wrote and waits for its threads.
    ///
    /// # Errors
    ///
    /// Why it had stopped already, if it had.
    pub fn stop(mut self) -> Result<(), Stopped> {
        self.halt()
    }

    fn halt(&mut self) -> Result<(), Stopped> {
        match std::mem::replace(&mut self.run, Run::Over) {
            Run::Over => Ok(()),
            Run::Paced => {
                self.handle.0.close();
                self.handle.0.failure().map_or(Ok(()), Err)
            }
            Run::Threads(Threads {
                disk,
                imager,
                ticker,
                ring,
            }) => {
                self.handle.0.close();
                drop(ring);
                let ticked = ticker.join().map_err(|_| Stopped::Panicked);
                let imaged = imager.join().map_err(|_| Stopped::Panicked);
                let synced = disk.join().map_err(|_| Stopped::Panicked);
                if let Some(failure) = self.handle.0.failure() {
                    return Err(failure);
                }
                ticked?;
                imaged?;
                Ok(synced??)
            }
        }
    }
}

impl<O> Drop for Node<O> {
    fn drop(&mut self) {
        // Closing again, after `stop`, finds nothing left to close.
        self.handle.0.close();
        if let Run::Threads(Threads {
            disk,
            imager,
            ticker,
            ring,
        }) = std::mem::replace(&mut self.run, Run::Over)
        {
            // Dropping cannot report; `stop` does.
            drop(ring);
            let _ticked = ticker.join();
            let _imaged = imager.join();
            let _synced = disk.join();
        }
    }
}

/// A replica's shared state, and its journal if a thread of its own
/// syncs it.
type Opened<S> = (Option<Journal>, Arc<S>);

/// A command and the way to its proposer.
type Proposal<O> = (Request, Awaits<O>);

/// What every thread that works the replica shares.
struct Shared<L, M: Machine> {
    driver: Mutex<Driver<L, M>>,
    /// Proposals no thread has handed to the core yet.
    proposals: Mutex<Vec<Proposal<M::Output>>>,
    /// The last write the disk's thread synced that no thread has told
    /// the core of yet. The disk's thread never waits for the core: the
    /// core may be waiting for it, for a new term or vote.
    synced: Mutex<Option<WriteId>>,
    /// The core's members as it last let go of them, for those that must
    /// not wait for it.
    members: Published,
    lookout: Lookout,
    stopped: AtomicBool,
    failure: Mutex<Option<Stopped>>,
}

/// `mutex`'s guard, or `None` once a thread panicked holding it.
fn lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    mutex.lock().ok()
}

impl<L: Link, M: Machine> Shared<L, M> {
    /// The replica of `parts`, which reads `clock`, and the journal if
    /// `disk` leaves it for a thread of its own.
    fn new(
        start: Start<L, M>,
        clock: Box<dyn Clock>,
        imager: Imager<M::Imaging>,
        disk: impl FnOnce(Journal) -> (Disk, Option<Journal>),
    ) -> Result<Opened<Self>, Stopped> {
        let Start {
            config,
            journal: (mut journal, recovered),
            link,
            machine,
            compaction,
            trail,
            waiting,
            sprout,
        } = start;
        let snapshot = recovered.base.last().index();
        let applied = machine.applied();
        if applied < snapshot {
            return Err(Stopped::Behind {
                machine: applied,
                snapshot,
            });
        }
        let kept = recovered.hard;
        let mut core = Core::recover(config, kept, recovered.base, recovered.entries);
        if let Some(sprout) = sprout {
            core.sprout(sprout);
        }
        core.remember(recovered.testimony);
        core.sweep(|id| machine.holds(id));
        if core.hard() != kept {
            // It comes back forgetful, in a new incarnation, which it must
            // not start twice: an acknowledgement from the one before may
            // tell of entries it lost.
            journal.write([Record::Hard(core.hard())])?;
            journal.sync()?;
        }
        if let Some(trail) = &trail {
            trail.begin(snapshot, |index| {
                core.entry(index).filter(|_| index <= applied)
            });
        }
        let (disk, journal) = disk(journal);
        let driver = Driver {
            core,
            link,
            machine,
            disk,
            applied,
            entered: None,
            waiting: BTreeMap::new(),
            holding: BTreeMap::new(),
            reads: Reads::default(),
            heeding: Vec::new(),
            watching: Vec::new(),
            fence: Fence::default(),
            clock,
            held: None,
            logged: 0,
            imager,
            assembly: Assembly::default(),
            fetched: None,
            compaction,
            trail,
        };
        let shared = Arc::new(Self {
            members: Published::new(driver.core.members().clone()),
            lookout: Lookout::new(waiting),
            driver: Mutex::new(driver),
            proposals: Mutex::new(Vec::new()),
            synced: Mutex::new(None),
            stopped: AtomicBool::new(false),
            failure: Mutex::new(None),
        });
        Ok((journal, shared))
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn fail(&self, failure: Stopped) {
        if let Some(mut first) = lock(&self.failure) {
            let _kept = first.get_or_insert(failure);
        }
        self.stop();
    }

    /// Tells the core what came of taking an image on the imager's
    /// thread.
    fn imaged(&self, imaged: io::Result<Imaged<Named<M::Image>>>) {
        match imaged {
            Ok(imaged) => self.work(|driver| driver.imaged(imaged)),
            Err(error) => self.fail(Stopped::Machine(error)),
        }
    }

    /// Does `task` with the core, waiting for it, then hands it what
    /// queued up.
    fn work(&self, task: impl FnOnce(&mut Driver<L, M>) -> Result<(), Stopped>) {
        if self.stopped() {
            return;
        }
        let Some(mut driver) = lock(&self.driver) else {
            return self.fail(Stopped::Panicked);
        };
        // It may have stopped while this thread waited for the core.
        if self.stopped() {
            return;
        }
        let done = task(&mut driver).and_then(|()| self.hand_over(&mut driver));
        driver.tell_leader();
        driver.tell_change();
        driver.link.flush();
        self.members
            .update(|published| driver.core.members_unlike(published));
        drop(driver);
        match done {
            Ok(()) => self.combine(),
            Err(failure) => self.fail(failure),
        }
    }

    /// Hands what queued up to the core for as long as no other thread
    /// holds it. One that does looks again once it lets the core go, so
    /// nothing waits for the next message.
    fn combine(&self) {
        while !self.stopped() && self.queued() {
            let mut driver = match self.driver.try_lock() {
                Ok(driver) => driver,
                Err(TryLockError::WouldBlock) => return,
                Err(TryLockError::Poisoned(poisoned)) => {
                    // The error holds the core, which stopping takes.
                    drop(poisoned);
                    return self.fail(Stopped::Panicked);
                }
            };
            if self.stopped() {
                return;
            }
            let done = self.hand_over(&mut driver);
            driver.link.flush();
            self.members
                .update(|published| driver.core.members_unlike(published));
            drop(driver);
            if let Err(failure) = done {
                return self.fail(failure);
            }
        }
    }

    fn queued(&self) -> bool {
        lock(&self.synced).is_some_and(|synced| synced.is_some())
            || lock(&self.proposals).is_some_and(|queue| !queue.is_empty())
    }

    fn hand_over(&self, driver: &mut Driver<L, M>) -> Result<(), Stopped> {
        let synced = lock(&self.synced)
            .map(|mut synced| synced.take())
            .ok_or(Stopped::Panicked)?;
        if let Some(id) = synced {
            driver.step(Event::Synced(id))?;
        }
        // A paced disk syncs as the core waits for it, or as its pace
        // says; the core hears of it here.
        while let Some(id) = driver.disk.take_synced() {
            driver.step(Event::Synced(id))?;
        }
        let batch = lock(&self.proposals)
            .map(|mut queue| std::mem::take(&mut *queue))
            .ok_or(Stopped::Panicked)?;
        if batch.is_empty() {
            return Ok(());
        }
        driver.propose(batch)
    }
}

impl<L: Link, M: Machine> Inbox<M::Output> for Shared<L, M> {
    fn propose(&self, request: Request, awaits: Awaits<M::Output>) {
        if self.stopped() {
            return;
        }
        let Some(mut queue) = lock(&self.proposals) else {
            return self.fail(Stopped::Panicked);
        };
        queue.push((request, awaits));
        drop(queue);
        self.combine();
    }

    fn found(&self, voters: BTreeSet<NodeId>, answer: Reply<M::Output>) {
        self.work(|driver| driver.found(voters, answer));
    }

    fn change(
        &self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
        answer: Reply<M::Output>,
    ) {
        self.work(|driver| driver.change(voters, learners, answer));
    }

    fn edit(&self, edit: Edit, answer: Reply<M::Output>) {
        self.work(|driver| {
            let (voters, learners) = driver.core.members().edited(edit);
            driver.change(voters, learners, answer)
        });
    }

    fn read(&self, answer: Reply<M::Output>) {
        self.work(|driver| driver.read(answer));
    }

    fn read_through(&self, answer: Reply<M::Output>) {
        // What was proposed before may wait for the core still.
        self.work(|driver| {
            self.hand_over(driver)?;
            driver.read_through(answer)
        });
    }

    fn give_lead(&self, to: NodeId, answer: Answer<Result<(), HandError>>) {
        self.work(|driver| driver.give_lead(to, answer));
    }

    fn changed(&self, seen: Status, answer: Answer<Status>) {
        self.work(|driver| {
            driver.watching.push((seen, answer));
            Ok(())
        });
    }

    fn led(&self, besides: Option<NodeId>, answer: Answer<NodeId>) {
        self.work(|driver| {
            driver.heeding.push((besides, answer));
            Ok(())
        });
    }

    fn witness(&self, fast: Fast, answer: Answer<Witnessed>) {
        self.work(|driver| driver.witness(fast, answer));
    }

    fn keep(&self, syncs: Syncs) {
        self.work(|driver| driver.keep(syncs));
    }

    fn protect(&self, protection: Protection) {
        self.work(|driver| driver.disk.protect(protection));
    }

    fn compact(&self) {
        self.work(Driver::compact);
    }

    fn renew(&self) {
        self.work(Driver::renew);
    }

    fn deliver(&self, from: NodeId, mail: Mail) {
        match mail {
            // A snapshot comes with its image, as an offer.
            Mail::Core(Message::Snapshot { .. }) => {}
            Mail::Core(message) => {
                self.work(|driver| driver.step(Event::Received { from, message }));
            }
            Mail::Image(transfer) => self.work(|driver| driver.transfer(from, transfer)),
        }
    }

    fn inquire(&self, others: BTreeSet<NodeId>) {
        self.work(|driver| {
            let mut asked = driver.core.members().everyone();
            asked.extend(others);
            let step = driver.core.inquire(asked);
            driver.carry(step)
        });
    }

    fn status(&self) -> Option<Status> {
        if self.stopped() {
            return None;
        }
        let driver = lock(&self.driver)?;
        Some(Status::of(&driver.core, driver.applied))
    }

    fn runs(&self) -> bool {
        !self.stopped()
    }

    fn dropped(&self) -> bool {
        lock(&self.failure).is_some_and(|failure| matches!(*failure, Some(Stopped::Dropped)))
    }

    fn lookout(&self) -> &Lookout {
        &self.lookout
    }

    fn members(&self) -> Option<Arc<Members>> {
        if self.stopped() {
            return None;
        }
        self.members.members()
    }

    fn close(&self) {
        self.stop();
        let mut driver = self.driver.lock().unwrap_or_else(PoisonError::into_inner);
        driver.imager.close();
        let closed = driver.disk.close();
        drop(driver);
        if let Err(failure) = closed {
            self.fail(failure);
        }
    }

    fn failure(&self) -> Option<Stopped> {
        lock(&self.failure).and_then(|mut failure| failure.take())
    }
}

impl<L: Link, M: Machine> Paced for Shared<L, M> {
    fn tick(&self) {
        self.work(Driver::tick);
    }

    fn sync(&self) {
        self.work(|driver| {
            let now = driver.clock.now();
            driver.disk.sync(now)
        });
    }

    fn crash(&self) {
        self.stop();
        self.driver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .disk
            .lose();
    }
}

impl<L: Link, M: Machine> Told for Shared<L, M> {
    /// Tells the disk's progress to the core without waiting for it.
    fn synced(&self, id: WriteId) {
        if let Some(mut synced) = lock(&self.synced) {
            *synced = Some(id);
        }
        self.combine();
    }

    /// Takes no more work. The tickets of the proposals it has report
    /// that it stopped, even after a thread panicked holding them.
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.proposals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let mut driver = self.driver.lock().unwrap_or_else(PoisonError::into_inner);
        driver.waiting.clear();
        driver.holding.clear();
        driver.reads = Reads::default();
        driver.heeding.clear();
        driver.watching.clear();
    }
}

struct Driver<L, M: Machine> {
    core: Core,
    link: L,
    machine: M,
    disk: Disk,
    applied: Index,
    /// The term of the last entry it applied.
    entered: Option<Term>,
    /// The proposals not yet decided, by index, with their term.
    waiting: BTreeMap<Index, (Term, Reply<M::Output>)>,
    /// The writes on the fast path to answer as appended once the disk
    /// holds them, by index, with their term.
    holding: BTreeMap<Index, (Term, Reply<M::Output>)>,
    /// The reads waiting for a lease.
    reads: Reads<M::Output>,
    /// Who waits to learn of a leader, but the one it names.
    heeding: Vec<(Option<NodeId>, Answer<NodeId>)>,
    /// Who waits for it to stand otherwise than it saw.
    watching: Vec<(Status, Answer<Status>)>,
    /// The last fence proposed here.
    fence: Fence,
    clock: Box<dyn Clock>,
    /// The image of the core's snapshot, once the replica took or was
    /// sent one since it started.
    held: Option<Held<M::Image>>,
    /// How many bytes the commands it applied since its last image take.
    logged: u64,
    /// Who takes its images.
    imager: Imager<M::Imaging>,
    /// The image a leader is sending it.
    assembly: Assembly<M::Stage>,
    /// When another replica last asked for chunks of its image.
    fetched: Option<Time>,
    compaction: Compaction,
    /// Where it keeps what it applied, for whoever copies its log.
    trail: Option<Trail>,
}

impl<L: Link, M: Machine> Driver<L, M> {
    fn step(&mut self, event: Event) -> Result<(), Stopped> {
        let step = self.core.handle(event);
        self.carry(step)?;
        // An answer may have renewed the lease, or a step taken it away.
        self.reads.retry(&self.core);
        Ok(())
    }

    /// Tells whoever waits for it to stand otherwise than it saw, once it
    /// does.
    fn tell_change(&mut self) {
        if self.watching.is_empty() {
            return;
        }
        let now = Status::of(&self.core, self.applied);
        let (told, waiting) = std::mem::take(&mut self.watching)
            .into_iter()
            .partition(|(seen, _)| *seen != now);
        self.watching = waiting;
        for (_, answer) in told {
            answer.send(now.clone());
        }
    }

    /// Tells whoever waits to learn of a leader, once the core knows one.
    fn tell_leader(&mut self) {
        let Some(leader) = self.core.leader() else {
            return;
        };
        let (told, waiting) = std::mem::take(&mut self.heeding)
            .into_iter()
            .partition(|(besides, _)| *besides != Some(leader));
        self.heeding = waiting;
        for (_, answer) in told {
            answer.send(leader);
        }
    }

    /// Reads the clock, then answers a read, or keeps it for later.
    fn read(&mut self, answer: Reply<M::Output>) -> Result<(), Stopped> {
        self.tick()?;
        self.reads.ask(&self.core, (None, answer));
        Ok(())
    }

    /// As [`Driver::read`], past every entry the log holds.
    fn read_through(&mut self, answer: Reply<M::Output>) -> Result<(), Stopped> {
        self.tick()?;
        let through = (self.core.term(), self.core.last().index());
        self.reads.ask(&self.core, (Some(through), answer));
        Ok(())
    }

    fn tick(&mut self) -> Result<(), Stopped> {
        let now = self.now();
        self.step(Event::Tick(now))
    }

    fn now(&self) -> Time {
        self.clock.now()
    }

    fn propose(&mut self, batch: Vec<Proposal<M::Output>>) -> Result<(), Stopped> {
        let (requests, answers): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .map(|(request, awaits)| {
                let awaits = self.unless_withheld(&request, awaits);
                (request, awaits)
            })
            .unzip();
        match self.core.submit(requests) {
            Ok((proposed, step)) => {
                self.wait_for(proposed, answers);
                self.carry(step)
            }
            Err(not) => {
                for awaits in answers {
                    awaits.answer().send(Outcome::Refused(not));
                }
                Ok(())
            }
        }
    }

    /// How long the proposer of `request` waits: a write on the fast path
    /// that the log drops, or the machine holds already, perhaps withheld,
    /// is not done once appended, so it waits until the machine applied
    /// it, which tells.
    fn unless_withheld(&self, request: &Request, awaits: Awaits<M::Output>) -> Awaits<M::Output> {
        match (request, awaits) {
            (Request::Fast(fast), Awaits::Held(answer, _))
                if self.core.drops(fast.id()) || self.machine.holds(fast.id()) =>
            {
                Awaits::Applied(answer)
            }
            (_, awaits) => awaits,
        }
    }

    /// Records `fast` as a witness, and answers once its disk holds the
    /// record; a refusal it answers at once.
    fn give_lead(
        &mut self,
        to: NodeId,
        answer: Answer<Result<(), HandError>>,
    ) -> Result<(), Stopped> {
        match self.core.hand_over(to) {
            Ok(step) => {
                answer.send(Ok(()));
                self.carry(step)
            }
            Err(error) => {
                answer.send(Err(error));
                Ok(())
            }
        }
    }

    fn witness(&mut self, fast: Fast, answer: Answer<Witnessed>) -> Result<(), Stopped> {
        let witnessed = self.core.witness(fast.clone());
        match witnessed {
            Witnessed::Recorded(term) => {
                self.disk
                    .witness(Testimony::new(fast, term), witnessed, answer)
            }
            Witnessed::Clashes(_) | Witnessed::Leads | Witnessed::Outside => {
                answer.send(witnessed);
                Ok(())
            }
        }
    }

    /// Has the disk sync as `syncs` says, and the core count as it may
    /// then.
    fn keep(&mut self, syncs: Syncs) -> Result<(), Stopped> {
        let keeping = match syncs {
            Syncs::EachWrite => Keeping::Synced,
            Syncs::Every(_) => Keeping::Loose,
        };
        self.disk.pace(syncs)?;
        let step = self.core.keep(keeping);
        self.carry(step)
    }

    fn found(&mut self, voters: BTreeSet<NodeId>, answer: Reply<M::Output>) -> Result<(), Stopped> {
        match self.core.found(voters) {
            Ok(step) => {
                // The founding entry is of term 0.
                let _earlier = self
                    .waiting
                    .insert(self.core.last().index(), (Term::ZERO, answer));
                self.carry(step)
            }
            Err(error) => {
                answer.send(Outcome::NotFounded(error));
                Ok(())
            }
        }
    }

    fn change(
        &mut self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
        answer: Reply<M::Output>,
    ) -> Result<(), Stopped> {
        let term = self.core.term();
        match self.core.change(voters, learners) {
            Ok((at, step)) => {
                let _earlier = self.waiting.insert(at, (term, answer));
                self.carry(step)
            }
            Err(error) => {
                let outcome = match error {
                    ChangeError::NotLeader(not) => Outcome::Refused(not),
                    other @ (ChangeError::Unsettled
                    | ChangeError::NoVoters
                    | ChangeError::Unchanged) => Outcome::Declined(other),
                };
                answer.send(outcome);
                Ok(())
            }
        }
    }

    fn wait_for(&mut self, proposed: Proposed, answers: Vec<Awaits<M::Output>>) {
        let mut index = proposed.after();
        for awaits in answers {
            let Some(next) = index.next() else {
                return;
            };
            index = next;
            let term = proposed.term();
            let answer = match awaits {
                Awaits::Appended(answer, checked) if self.settled(term, checked) => {
                    self.reads.appended(term, index);
                    answer.send(Outcome::Appended(Position::new(index, term)));
                    continue;
                }
                // A change of members under way could leave too few of
                // the voters the writer counts to take it back.
                Awaits::Held(answer, checked)
                    if self.settled(term, checked)
                        && Status::of(&self.core, self.applied).settled() =>
                {
                    let _earlier = self.holding.insert(index, (term, answer));
                    continue;
                }
                Awaits::Fence(answer) => {
                    self.fence = Fence::At(term, index);
                    answer
                }
                Awaits::Applied(answer) | Awaits::Appended(answer, _) | Awaits::Held(answer, _) => {
                    answer
                }
            };
            let _earlier = self.waiting.insert(index, (term, answer));
        }
    }

    /// Whether the machine as it applied the log up to `checked` tells
    /// what becomes of a command the leader in `term` appends now: its
    /// term began at or before `checked`, so every earlier leader's entry
    /// is in, and every fence it proposed since is too.
    fn settled(&self, term: Term, checked: Index) -> bool {
        let began = self.core.led_from().is_some_and(|first| first <= checked);
        began && !self.fence.after(term, checked)
    }

    /// Carries out `step` in the order the core asks for: the term and
    /// vote durable first, then the writes queued, then the messages,
    /// then the commit, after which the core may go on with a change of
    /// members.
    fn carry(&mut self, step: Step) -> Result<(), Stopped> {
        let (hard, snapshot, accepted, writes, sends, commit) = step.into_parts();
        if let Some(Snapshot::Received(_)) = &snapshot {
            self.replaced();
        }
        // The snapshot is everything the replica keeps from now on, with
        // its term and vote and the entries after it.
        let dropped = matches!(snapshot, Some(Snapshot::Dropped));
        let restart = snapshot.map(|snapshot| {
            let until = match &snapshot {
                Snapshot::Taken { .. } => Until::Queued,
                Snapshot::Received(_) | Snapshot::Dropped => Until::Durable,
            };
            Restart::new(
                self.core.hard(),
                snapshot.into_parts(),
                self.core.testimony(),
                until,
            )
        });
        for write in &writes {
            self.overwritten(write);
        }
        self.disk.write(hard, restart, (accepted, writes))?;
        if dropped {
            // Its machine still holds what the log no longer does.
            return Err(Stopped::Dropped);
        }
        for outgoing in sends {
            let (to, message) = outgoing.into_parts();
            match message {
                Message::Snapshot { term, base } => self.offer(to, term, &base)?,
                message @ (Message::RequestVote { .. }
                | Message::Vote { .. }
                | Message::PreVote { .. }
                | Message::PreVoted { .. }
                | Message::Append(_)
                | Message::Ack { .. }
                | Message::Unheard { .. }
                | Message::Handover { .. }
                | Message::Inquiry { .. }
                | Message::Dismiss { .. }) => self.link.send(to, Mail::Core(message)),
            }
        }
        if let Some(commit) = commit {
            self.apply(commit);
            let settled = self.core.settle();
            self.carry(settled)?;
            self.compact_if_due()?;
        }
        if self.imager.idle() {
            // An image under way takes the place of the entries up to where
            // it was taken, and needs those after.
            self.core.shed(self.applied);
        }
        self.orphan();
        self.release();
        Ok(())
    }

    /// Answers the writes on the fast path its disk now holds, with their
    /// records, as appended.
    fn release(&mut self) {
        let durable = self.core.durable();
        while let Some(entry) = self.holding.first_entry() {
            let at = *entry.key();
            if at > durable {
                return;
            }
            let (term, answer) = entry.remove();
            self.reads.appended(term, at);
            answer.send(Outcome::Appended(Position::new(at, term)));
        }
    }

    /// Puts a snapshot in place of the entries applied, once there are
    /// enough of them.
    fn compact_if_due(&mut self) -> Result<(), Stopped> {
        if self.due() {
            self.compact()?;
        }
        Ok(())
    }

    /// Whether enough entries are applied for a snapshot, and no replica
    /// is fetching the last.
    fn due(&self) -> bool {
        !self.puts_off()
            && self
                .compaction
                .due(self.core.snapshotted(), self.applied, self.growth())
    }

    /// The bytes of commands logged since the last snapshot, and those of
    /// its image.
    fn growth(&self) -> (u64, u64) {
        let imaged = self.held.as_ref().map_or(0, Held::size);
        (self.logged, imaged)
    }

    /// Whether the next image waits for a replica that is fetching the
    /// last, which would begin again.
    fn puts_off(&self) -> bool {
        let now = self.clock.now();
        let fetching = self.fetched.is_some_and(|at| now < at.after(FETCHES));
        fetching && self.compaction.put_off(self.growth())
    }

    /// Has the machine take an image of the entries applied, if the core
    /// lets it put a snapshot in their place, and puts it there once it
    /// is taken ([`Driver::imaged`]): the image is durable before the
    /// journal drops the entries. A replica on threads of its own goes on
    /// meanwhile.
    fn compact(&mut self) -> Result<(), Stopped> {
        if !self.imager.idle() || self.core.compactable(self.applied).is_err() {
            return Ok(());
        }
        self.take_image()
    }

    /// As [`Driver::compact`], but takes an image in place of the last
    /// snapshot's too, if that holds every entry applied; and none while a
    /// replica is fetching the last, unless much was logged since.
    fn renew(&mut self) -> Result<(), Stopped> {
        if self.puts_off() {
            return Ok(());
        }
        if self.applied > Index::ZERO
            && self.imager.idle()
            && self.applied == self.core.snapshotted()
        {
            self.take_image()
        } else {
            self.compact()
        }
    }

    /// Has the machine take an image of the entries applied.
    fn take_image(&mut self) -> Result<(), Stopped> {
        let imaging = self.machine.hold(self.applied).map_err(Stopped::Machine)?;
        match self.imager.hand(imaging)? {
            Handed::Taken(imaged) => self.imaged(imaged),
            Handed::Later => Ok(()),
        }
    }

    /// Puts a snapshot in place of the entries `imaged` holds, if the
    /// core still lets it; or the image in place of the last snapshot's.
    fn imaged(&mut self, imaged: Imaged<Named<M::Image>>) -> Result<(), Stopped> {
        self.imager.done();
        let Imaged::At(at, named) = imaged else {
            return Ok(());
        };
        if at == self.core.snapshotted() {
            self.held = Some(named.at(self.core.base()));
            return Ok(());
        }
        let Ok(step) = self.core.compact(at) else {
            return Ok(());
        };
        self.held = Some(named.at(self.core.base()));
        self.logged = 0;
        self.carry(step)
    }

    /// Offers `to` the image of the snapshot `base` the core of `term`
    /// sends it. Without one, it takes the image now, which the core sends
    /// with its next heartbeat.
    fn offer(&mut self, to: NodeId, term: Term, base: &Base) -> Result<(), Stopped> {
        if let Some(held) = &self.held
            && held.ends_at(base.last())
        {
            self.link.send(to, Mail::Image(held.offer(term)));
            return Ok(());
        }
        if self.applied == self.core.snapshotted() {
            // Its machine holds just the snapshot, as when it started.
            let image = self.machine.image(self.applied).map_err(Stopped::Machine)?;
            let held = Held::name(base.clone(), image).map_err(Stopped::Machine)?;
            self.link.send(to, Mail::Image(held.offer(term)));
            self.held = Some(held);
            return Ok(());
        }
        self.compact()
    }

    /// Takes part of an image `from` another replica.
    fn transfer(&mut self, from: NodeId, transfer: Transfer) -> Result<(), Stopped> {
        let assembled = match transfer {
            Transfer::Offer {
                term,
                base,
                manifest,
            } => {
                if term < self.core.term() {
                    return Ok(());
                }
                if base.last().index() <= self.applied {
                    // The machine holds it: the core needs no image.
                    let message = Message::Snapshot { term, base };
                    return self.step(Event::Received { from, message });
                }
                let machine = &mut self.machine;
                self.assembly
                    .offered(
                        (term, base, manifest),
                        self.held.as_ref(),
                        || machine.stage(),
                        self.clock.now(),
                    )
                    .map_err(Stopped::Machine)?
            }
            Transfer::Want { term, at, lacks } => return self.send_chunks(from, term, at, &lacks),
            Transfer::Chunk {
                term,
                at,
                index,
                bytes,
            } => {
                if term < self.core.term() {
                    return Ok(());
                }
                self.assembly
                    .chunk(at, index, bytes, self.clock.now())
                    .map_err(Stopped::Machine)?
            }
        };
        match assembled {
            Assembled::Nothing => Ok(()),
            Assembled::Ask(want) => {
                self.link.send(from, Mail::Image(want));
                Ok(())
            }
            // The machine went past it while the chunks came: it holds it.
            Assembled::Whole { term, base, .. } if base.last().index() <= self.applied => {
                let message = Message::Snapshot { term, base };
                self.step(Event::Received { from, message })
            }
            Assembled::Whole { term, base, stage } => self.restore(from, term, base, stage),
        }
    }

    /// Sends `to` the chunks it `lacks` of the image at `at`, if this is
    /// the image it holds and it still leads `term`.
    fn send_chunks(
        &mut self,
        to: NodeId,
        term: Term,
        at: Position,
        lacks: &[u32],
    ) -> Result<(), Stopped> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        if term != self.core.term() || !held.ends_at(at) {
            return Ok(());
        }
        self.fetched = Some(self.clock.now());
        for chunk in held.chunks(term, lacks).map_err(Stopped::Machine)? {
            self.link.send(to, Mail::Image(chunk));
        }
        Ok(())
    }

    /// Puts the image of the snapshot `base` in the machine's place, then
    /// the snapshot in the core's log.
    fn restore(
        &mut self,
        from: NodeId,
        term: Term,
        base: Base,
        stage: M::Stage,
    ) -> Result<(), Stopped> {
        let at = base.last().index();
        self.machine.restore(stage, at).map_err(Stopped::Machine)?;
        self.applied = at;
        let image = self.machine.image(self.applied).map_err(Stopped::Machine)?;
        self.held = Some(Held::name(base.clone(), image).map_err(Stopped::Machine)?);
        self.logged = 0;
        let machine = &self.machine;
        self.core.sweep(|id| machine.holds(id));
        self.replaced();
        let message = Message::Snapshot { term, base };
        self.step(Event::Received { from, message })
    }

    /// Once a leader's snapshot took the place of its machine or its log,
    /// it learns no more of its proposals: they may commit or not.
    fn replaced(&mut self) {
        let waiting = std::mem::take(&mut self.waiting).into_values();
        let holding = std::mem::take(&mut self.holding).into_values();
        for (_, answer) in waiting.chain(holding) {
            answer.send(Outcome::Unknown);
        }
    }

    /// Tells the proposals `write` takes out of the log that they are
    /// lost. Only the leader that proposed an entry writes it, so one the
    /// write replaces, or cuts off past its end, cannot come back.
    fn overwritten(&mut self, write: &Write) {
        lose(&mut self.waiting, write);
        lose(&mut self.holding, write);
    }

    /// Once it stepped down, and was left out of the members or finds no
    /// quorum to elect a leader, it may learn of no more commits: its
    /// proposals' outcomes are unknown.
    fn orphan(&mut self) {
        if self.waiting.is_empty() || !(self.core.left_out() || self.core.forsaken()) {
            return;
        }
        for (_, answer) in std::mem::take(&mut self.waiting).into_values() {
            answer.send(Outcome::Unknown);
        }
    }

    fn apply(&mut self, commit: Index) {
        while self.applied < commit {
            let Some(index) = self.applied.next() else {
                return;
            };
            self.applied = index;
            let Some(entry) = self.core.entry(index) else {
                return;
            };
            if let Some(trail) = &self.trail {
                trail.note(index, entry);
            }
            let term = entry.term();
            let (logged, machine) = (&mut self.logged, &mut self.machine);
            if self.entered.replace(term) != Some(term) {
                machine.enter(term);
            }
            let mut count = |command: &[u8]| {
                let length = u64::try_from(command.len()).unwrap_or(u64::MAX);
                *logged = logged.saturating_add(length);
            };
            let output = match entry.payload() {
                Payload::Command(command) => {
                    count(command);
                    Some(machine.apply(index, command))
                }
                Payload::Fast(fast) => {
                    count(fast.command());
                    Some(machine.apply_fast(index, fast))
                }
                Payload::Drop(id) => {
                    machine.withhold(index, *id);
                    None
                }
                Payload::Blank | Payload::Change(_) => None,
            };
            self.decide(index, term, output);
        }
    }

    /// Tells the proposals up to `index` what became of them, now that an
    /// entry of `term` committed there, which gave `output` if it was a
    /// command.
    fn decide(&mut self, index: Index, term: Term, mut output: Option<M::Output>) {
        while let Some(entry) = self.waiting.first_entry() {
            let at = *entry.key();
            if at > index {
                return;
            }
            let (proposed, answer) = entry.remove();
            let committed = at == index && proposed == term;
            let outcome = if !committed {
                Outcome::Lost
            } else if let Some(output) = output.take() {
                self.machine.proposed_here();
                Outcome::Applied(index, output)
            } else {
                Outcome::Committed(index)
            };
            answer.send(outcome);
        }
    }
}

/// Tells the proposals of `proposals` that `write` takes out of the log
/// that they are lost.
fn lose<O>(proposals: &mut BTreeMap<Index, (Term, Reply<O>)>, write: &Write) {
    let lost: Vec<Index> = proposals
        .range((Bound::Excluded(write.keep()), Bound::Unbounded))
        .filter(|&(&at, &(term, _))| write.term_at(at) != Some(term))
        .map(|(&at, _)| at)
        .collect();
    for at in lost {
        if let Some((_, answer)) = proposals.remove(&at) {
            answer.send(Outcome::Lost);
        }
    }
}

/// The last fence a leader proposed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Fence {
    #[default]
    None,
    /// In this term, at this index.
    At(Term, Index),
}

impl Fence {
    /// Whether it sits after `checked` in `term`. One proposed in an
    /// earlier term is before the term's first entry, or gone from the
    /// log.
    fn after(self, term: Term, checked: Index) -> bool {
        match self {
            Self::At(fenced, at) if fenced == term => at > checked,
            Self::At(..) | Self::None => false,
        }
    }
}

/// The ticker's thread, until `bell` rings or hangs up.
fn tick<L: Link, M: Machine>(bell: &Receiver<()>, pulse: Duration, shared: &Shared<L, M>) {
    while bell.recv_timeout(pulse) == Err(RecvTimeoutError::Timeout) {
        shared.work(Driver::tick);
    }
}

#[cfg(test)]
mod tests;
