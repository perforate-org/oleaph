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
use std::num::NonZeroU64;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use oleaph_consensus::NodeId;

use oleaph_wal::Protection;

use crate::core::{
    ChangeError, CompactError, Config, Core, Event, HandError, Proposed, Request, Snapshot, Sprout,
    Standing, Step, Time, Until, Witnessed, Write, WriteId,
};
use crate::image::{Heard, Here, Imaged, Images, Transfer};
use crate::journal::{Journal, JournalError, Record, Recovered};
use crate::log::{Base, Fast, Payload, Testimony};
use crate::members::{Edit, Members};
use crate::message::Message;
use crate::position::{Index, Position, Term};

use self::answer::{Answer, Awaits, Lookout, Reply, lose};
pub use self::answer::{Outcome, Stopped, Ticket, Waiting};
use self::clock::Paced;
pub use self::clock::{Clock, Pace, Wall};
pub use self::compaction::Compaction;
use self::compaction::{Backlog, Plan};
pub use self::disk::Syncs;
use self::disk::{Disk, Paces, Restart, Told};
use self::flow::{Allowed, Flow};
use self::imager::{Busy, Handed, Imager, Served};
use self::likeness::Comparing;
pub use self::likeness::Likeness;
pub use self::machine::{Kept, Machine, Strain, Upkeep};
pub use self::mail::{Link, Mail};
use self::reads::{Fence, Reads};
use self::shelf::{Shelf, Shelved, Shelver};
use self::status::Published;
pub use self::status::Status;
pub use self::trail::{Trail, Trailed};

mod answer;
mod clock;
mod compaction;
mod disk;
mod flow;
mod imager;
mod likeness;
mod machine;
mod mail;
mod reads;
mod shelf;
mod status;
mod trail;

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

    /// Proposes `command`, which others than the shard act on once it
    /// applied, as [`Handle::fence`] does: a power loss does not take it
    /// back, even while the replicas sync their journals only every so often
    /// ([`Syncs::Every`]).
    pub fn firm(&self, command: impl Into<Arc<[u8]>>) -> Ticket<Outcome<O>> {
        let (answer, ticket) = answer::channel(self.0.lookout());
        self.0
            .propose(Request::Firm(command.into()), Awaits::Fence(answer));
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
    /// `checked`, and records it as a witness in its term. Once its disk
    /// holds the entry and the record it answers [`Outcome::Held`], if
    /// nothing between `checked` and the entry could change what the write
    /// does (see [`Handle::append`]) and it can tell whose records count
    /// (see [`Core::witnesses`]): the write is done once enough of those
    /// witnessed it in the term it names (see [`Handle::witness`]).
    /// Otherwise it answers as [`Handle::propose`], once it applied it.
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

    /// Whether it stopped as most of the others came to another state
    /// ([`Stopped::Astray`]).
    #[must_use]
    pub fn astray(&self) -> bool {
        self.0.astray()
    }

    /// What broke it, if it stopped by itself: neither a replica that was
    /// told to stop nor one that the members left out broke.
    #[must_use]
    pub fn broke(&self) -> Option<String> {
        self.0.broke()
    }

    /// The bytes of commands a second that it asks its proposers to keep to, as
    /// the leader, while its disk or a quorum's is behind: more would fill its
    /// memory.
    #[must_use]
    pub fn allowed(&self) -> Option<NonZeroU64> {
        self.0.allowed()
    }

    /// Whether it still runs: unlike [`Handle::status`], this never waits
    /// for the core.
    #[must_use]
    pub fn runs(&self) -> bool {
        self.0.runs()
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
    fn allowed(&self) -> Option<NonZeroU64>;
    fn runs(&self) -> bool;
    fn dropped(&self) -> bool;
    fn astray(&self) -> bool;
    fn broke(&self) -> Option<String>;
    /// Stops taking work and lets the disk's thread go.
    fn close(&self);
    /// The first failure that stopped it, if one did.
    fn failure(&self) -> Option<Stopped>;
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
    shelf: Option<PathBuf>,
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
            shelf: None,
        }
    }

    /// As the leader, it keeps the log that a follower needs yet in files in
    /// the directory `dir` where memory has no room for it: a follower that
    /// takes long to take a large image needs all that was written meanwhile.
    /// The files are gone once it stops.
    #[must_use]
    pub fn shelving(mut self, dir: PathBuf) -> Self {
        self.shelf = Some(dir);
        self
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
    shelver: JoinHandle<()>,
    ticker: JoinHandle<()>,
    /// Dropping it wakes the ticker to end.
    ring: Sender<()>,
}

impl<O: Send + 'static> Node<O> {
    /// Starts the replica of `parts` from what its journal held and what
    /// its machine holds, on threads of its own: a ticker, one that syncs
    /// the journal, one that takes the machine's images, and one that keeps
    /// the shelf.
    ///
    /// # Errors
    ///
    /// [`Stopped::Behind`] when the machine holds less than the journal's
    /// snapshot.
    pub fn start<L: Link, M: Machine<Output = O>>(mut start: Start<L, M>) -> Result<Self, Stopped> {
        let pulse = start.config.pulse();
        let (jobs, queue) = disk::way();
        let (hand, handed) = mpsc::channel();
        let (stow, stows) = mpsc::channel();
        let shelf = Shelf::new(start.shelf.take());
        let way = (
            Imager::Thread(Some(hand), Busy::Idle),
            Shelver::Thread(Some(stow)),
        );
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
            thread::spawn(move || imager::serve(&handed, &*shared))
        };
        let shelver = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || shelf::serve(shelf, &stows, |shelved| shared.shelved(shelved)))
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
                shelver,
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
        mut start: Start<L, M>,
        clock: impl Clock,
    ) -> Result<(Self, Pace), Stopped> {
        let shelf = Shelf::new(start.shelf.take());
        let ways = (Imager::AtOnce, Shelver::AtOnce(shelf));
        let (_, shared) = Shared::new(start, Box::new(clock), ways, |journal| {
            (Disk::paced(journal), None)
        })?;
        let paced: Arc<dyn Paced> = Arc::<Shared<L, M>>::clone(&shared);
        let pace = Pace::new(paced);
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
                shelver,
                ticker,
                ring,
            }) => {
                self.handle.0.close();
                drop(ring);
                let ticked = ticker.join().map_err(|_| Stopped::Panicked);
                let imaged = imager.join().map_err(|_| Stopped::Panicked);
                let shelved = shelver.join().map_err(|_| Stopped::Panicked);
                let synced = disk.join().map_err(|_| Stopped::Panicked);
                if let Some(failure) = self.handle.0.failure() {
                    return Err(failure);
                }
                ticked?;
                imaged?;
                shelved?;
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
            shelver,
            ticker,
            ring,
        }) = std::mem::replace(&mut self.run, Run::Over)
        {
            // Dropping cannot report; `stop` does.
            drop(ring);
            let _ticked = ticker.join();
            let _imaged = imager.join();
            let _shelved = shelver.join();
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
    /// What it allows its proposers, for the same.
    allowed: Allowed,
    lookout: Lookout,
    stopped: AtomicBool,
    failure: Mutex<Option<Stopped>>,
}

/// Does `task`, of which a panic only stops the replica: whichever thread
/// comes first applies what others proposed too, one that serves a client or
/// the network, say, which has more to do than this shard. Nothing looks at
/// what the panic left half done: the core stays poisoned, and stopping only
/// empties it.
fn contained(task: impl FnOnce() -> Result<(), Stopped>) -> Result<(), Stopped> {
    panic::catch_unwind(AssertUnwindSafe(task)).unwrap_or(Err(Stopped::Panicked))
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
        (imager, shelver): (Imager<M::Imaging>, Shelver),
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
            ..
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
        let config = config.within(compaction.room());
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
        let noted = machine.noted().map_err(Stopped::Machine)?;
        let (disk, journal) = disk(journal);
        let comparing = Comparing::from(applied, machine.footprint());
        let mut driver = Driver {
            core,
            link,
            machine,
            disk,
            paces: Paces::default(),
            applied,
            entered: None,
            waiting: BTreeMap::new(),
            holding: BTreeMap::new(),
            reads: Reads::default(),
            heeding: Vec::new(),
            watching: Vec::new(),
            fence: Fence::default(),
            clock,
            images: Images::default(),
            imager,
            shelver,
            backlog: Backlog::new(compaction),
            plan: Plan::default(),
            imaging: None,
            trail,
            retained: (Index::ZERO, Index::ZERO),
            comparing,
            flow: Flow::new(compaction.room()),
        };
        driver.apply(noted.min(driver.core.last().index()))?;
        driver.core.resume(driver.applied);
        driver.retain();
        let shared = Arc::new(Self {
            allowed: driver.flow.allowed(),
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

    /// Tells the core what came of a job of the shelf's thread.
    fn shelved(&self, shelved: Shelved) {
        self.work(|driver| driver.shelved(shelved));
    }

    /// Does `task` with the core, waiting for it, then hands it what
    /// queued up.
    fn work(&self, task: impl FnOnce(&mut Driver<L, M>) -> Result<(), Stopped>) {
        match contained(|| self.work_held(task)) {
            Ok(()) => self.combine(),
            Err(failure) => self.fail(failure),
        }
    }

    fn work_held(
        &self,
        task: impl FnOnce(&mut Driver<L, M>) -> Result<(), Stopped>,
    ) -> Result<(), Stopped> {
        if self.stopped() {
            return Ok(());
        }
        let mut driver = lock(&self.driver).ok_or(Stopped::Panicked)?;
        // It may have stopped while this thread waited for the core.
        if self.stopped() {
            return Ok(());
        }
        let done = task(&mut driver).and_then(|()| self.hand_over(&mut driver));
        driver.tell_leader();
        driver.tell_change();
        self.leave(&mut driver);
        drop(driver);
        done
    }

    /// Hands what queued up to the core for as long as no other thread
    /// holds it. One that does looks again once it lets the core go, so
    /// nothing waits for the next message.
    fn combine(&self) {
        if let Err(failure) = contained(|| self.combine_held()) {
            self.fail(failure);
        }
    }

    fn combine_held(&self) -> Result<(), Stopped> {
        while !self.stopped() && self.queued() {
            let mut driver = match self.driver.try_lock() {
                Ok(driver) => driver,
                Err(TryLockError::WouldBlock) => return Ok(()),
                Err(TryLockError::Poisoned(_)) => return Err(Stopped::Panicked),
            };
            if self.stopped() {
                return Ok(());
            }
            let done = self.hand_over(&mut driver);
            self.leave(&mut driver);
            drop(driver);
            done?;
        }
        Ok(())
    }

    /// Sends what the core left to send, and tells of its members, before
    /// another thread has it.
    fn leave(&self, driver: &mut Driver<L, M>) {
        driver.link.flush();
        self.members
            .update(|published| driver.core.members_unlike(published));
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

impl<L: Link, M: Machine> Served<M::Image> for Shared<L, M> {
    fn imaged(&self, imaged: io::Result<Imaged<M::Image>>) {
        match imaged {
            Ok(imaged) => self.work(|driver| driver.imaged(imaged)),
            Err(error) => self.fail(Stopped::Machine(error)),
        }
    }

    fn kept(&self, kept: io::Result<Kept>) {
        match kept {
            Ok(Kept::Done) => {
                self.work(|driver| driver.flow.keep_up(&mut driver.machine, &driver.imager));
            }
            // What is there now comes after an image.
            Ok(Kept::Moot) => {}
            Err(_) if self.stopped() => {}
            Err(error) => self.fail(Stopped::Machine(error)),
        }
    }

    fn goes_on(&self) -> io::Result<()> {
        let stopped = self.stopped().then(|| io::ErrorKind::Interrupted.into());
        stopped.map_or(Ok(()), Err)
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
            Mail::Likeness(likeness) => self.work(|driver| driver.hears((from, likeness))),
            Mail::Strain(strain) => self.work(|driver| {
                let now = driver.now();
                driver.flow.hears(from, strain, now);
                Ok(())
            }),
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
        Some(driver.status())
    }

    fn allowed(&self) -> Option<NonZeroU64> {
        self.allowed.rate()
    }

    fn runs(&self) -> bool {
        !self.stopped()
    }

    fn dropped(&self) -> bool {
        lock(&self.failure).is_some_and(|failure| matches!(*failure, Some(Stopped::Dropped)))
    }

    fn astray(&self) -> bool {
        lock(&self.failure).is_some_and(|failure| matches!(*failure, Some(Stopped::Astray(_))))
    }

    fn broke(&self) -> Option<String> {
        lock(&self.failure)?
            .as_ref()
            .filter(|why| !matches!(why, Stopped::Dropped))
            .map(ToString::to_string)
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
        driver.shelver.close();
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
    fn tick(&self) -> Option<Duration> {
        let mut pause = None;
        self.work(|driver| {
            driver.tick()?;
            pause = Some(driver.core.pause());
            Ok(())
        });
        pause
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
    paces: Paces,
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
    /// The images it holds, and the one a leader is sending it.
    images: Images<M::Image, M::Stage>,
    /// Who takes its images.
    imager: Imager<M::Imaging>,
    /// Who keeps its shelf.
    shelver: Shelver,
    /// What came since its last image.
    backlog: Backlog,
    /// Where it takes the next.
    plan: Plan,
    /// What its machine holds to take an image of, up to there, until its disk
    /// holds the log that far.
    imaging: Option<(Index, M::Imaging)>,
    /// Where it keeps what it applied, for whoever copies its log.
    trail: Option<Trail>,
    /// How much of the log the disk held, and how far it had applied, when
    /// its machine was last told.
    retained: (Index, Index),
    /// Its part in the comparison of the replicas' states.
    comparing: Comparing,
    /// How far its disk is behind, and the others'.
    flow: Flow,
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
        let now = self.status();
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
        self.step(Event::Tick(now))?;
        self.compact_if_due()?;
        self.compare(now);
        if self.leads() {
            let own = (self.core.me(), self.core.grew());
            let members = self.core.members().clone();
            self.flow.leads(own, (&members, &self.core.abreast()), now);
        } else if let Some(strain) = self.flow.follows(self.core.grew())
            && let Some(leader) = self.core.leader()
        {
            self.link.send(leader, Mail::Strain(strain));
        }
        Ok(())
    }

    fn status(&self) -> Status {
        Status::of(&self.core, self.applied, &self.comparing)
    }

    /// As the leader, asks the others `now` and then whether their states are
    /// its own.
    fn compare(&mut self, now: Time) {
        if self.core.standing() != Standing::Leader {
            return self.comparing.follows();
        }
        if self.comparing.is_due(now) {
            let members = self.core.members().clone();
            let asks = self.comparing.asks(self.core.me(), members, now);
            self.say(asks);
        }
    }

    fn hears(&mut self, heard: (NodeId, Likeness)) -> Result<(), Stopped> {
        let says = self.comparing.hears(heard, self.core.me())?;
        self.say(says);
        Ok(())
    }

    fn say(&mut self, says: impl IntoIterator<Item = (NodeId, Likeness)>) {
        for (to, likeness) in says {
            self.link.send(to, Mail::Likeness(likeness));
        }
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
            Witnessed::Recorded { term, .. } => {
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
        let step = self.core.keep(self.paces.ask(syncs));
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
                Awaits::Held(answer, checked)
                    if self.settled(term, checked) && self.core.witnesses().is_some() =>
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
        self.paces.set(self.core.recall(), &mut self.disk)?;
        let due = step.until();
        let (hard, snapshot, accepted, writes, sends, commit) = step.into_parts();
        let hard = hard.map(|hard| (hard, due));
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
        if dropped {
            self.machine.relinquish().map_err(Stopped::Machine)?;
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
                message @ (Message::RequestVote(_)
                | Message::Vote { .. }
                | Message::PreVote(_)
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
            let since = self.clock.now();
            self.reach(commit)?;
            self.apply(commit)?;
            self.backlog.spent(since, self.clock.now());
            let settled = self.core.settle();
            self.carry(settled)?;
            self.compact_if_due()?;
        }
        self.hand_image()?;
        if self.takes_none() {
            // An image under way takes the place of the entries up to where
            // it was taken, and needs those after.
            self.core.shed(self.applied);
        }
        self.stow()?;
        self.orphan();
        self.release();
        self.retain();
        Ok(())
    }

    /// Does with the shelf what the core asks. It takes about as many bytes as
    /// two images: a follower that needs more of the log than that had better
    /// take a new image. Then lets go of the images before its own that no
    /// follower is taking.
    fn stow(&mut self) -> Result<(), Stopped> {
        let most = self.size().saturating_mul(2);
        let mut told = Vec::new();
        for stow in self.core.stows() {
            told.extend(self.shelver.hand((stow, most))?);
        }
        // A follower does not know who awaits its own, but who asked last.
        if self.leads() || !self.backlog.fetching(self.clock.now()) {
            self.images.shed(|| self.core.awaited());
        }
        told.into_iter().try_for_each(|told| self.shelved(told))
    }

    /// Tells the core what came of a job of the shelf.
    fn shelved(&mut self, shelved: Shelved) -> Result<(), Stopped> {
        let step = match shelved {
            Shelved::Put(name, put) => {
                self.core.stowed(name, put);
                return self.stow();
            }
            Shelved::Got(name, got) => self.core.fetched(name, got),
        };
        self.carry(step)
    }

    /// Tells the machine how much of the log the disk holds, when that or
    /// what it applied changed since it was told.
    fn retain(&mut self) {
        let now = (self.core.durable(), self.applied);
        if std::mem::replace(&mut self.retained, now) != now {
            self.machine.retained(now.0);
        }
    }

    /// Answers the writes on the fast path its disk now holds, with their
    /// records, and says whose records of them count, as it knows now. If it
    /// cannot tell any more, their writers wait until it applied them.
    fn release(&mut self) {
        let durable = self.core.durable();
        while let Some(entry) = self.holding.first_entry() {
            let at = *entry.key();
            if at > durable {
                return;
            }
            let (term, answer) = entry.remove();
            let witnesses = self.core.witnesses().filter(|_| self.core.term() == term);
            if let Some(witnesses) = witnesses {
                self.reads.appended(term, at);
                answer.send(Outcome::Held(Position::new(at, term), witnesses));
            } else {
                let _earlier = self.waiting.insert(at, (term, answer));
            }
        }
    }

    /// Puts a snapshot in place of the entries applied, once there are
    /// enough of them: as the leader, once the others took their last one, or
    /// had a while to; otherwise once its leader did not say in a while where.
    fn compact_if_due(&mut self) -> Result<(), Stopped> {
        if !self.due() {
            return Ok(());
        }
        let now = self.clock.now();
        let waited = if self.leads() {
            self.backlog.full() || self.plan.all_follow(&self.core.abreast(), now)
        } else {
            self.plan.ripe(now)
        };
        if waited { self.compact() } else { Ok(()) }
    }

    /// Whether enough entries are applied for a snapshot, or none come any
    /// more, and no replica is fetching the last.
    fn due(&mut self) -> bool {
        let (base, size) = (self.core.snapshotted(), self.size());
        let rests = self.backlog.rests(self.clock.now(), size);
        !self.puts_off() && (rests || self.backlog.due(base, self.applied, size))
    }

    /// The bytes of its image, none if it holds none.
    fn size(&self) -> u64 {
        self.images.size()
    }

    /// Whether the next image waits for a replica that is fetching the
    /// last.
    fn puts_off(&self) -> bool {
        self.backlog.puts_off(self.clock.now(), self.size())
    }

    /// Has the machine take an image of the entries applied, if the core
    /// lets it put a snapshot in their place, and puts it there once it
    /// is taken ([`Driver::imaged`]): the image is durable before the
    /// journal drops the entries. A replica on threads of its own goes on
    /// meanwhile.
    ///
    /// A leader takes it where its log ends now, once it applied that, and
    /// tells the others to do so too: each then holds the same image, for a
    /// replica that lacks it to have from all of them. None of them is past
    /// there when it hears of it: what comes after was not proposed yet.
    fn compact(&mut self) -> Result<(), Stopped> {
        if !self.may_take() {
            return Ok(());
        }
        if !self.leads() {
            return self.take_image();
        }
        let at = self.core.last().index();
        if self.plan.lies_in(self.applied, at) {
            return Ok(());
        }
        self.take_together(at)
    }

    /// As the leader, takes its next image once it applied its log up to `at`,
    /// and tells the others to do so too.
    fn take_together(&mut self, at: Index) -> Result<(), Stopped> {
        let term = self.core.term();
        for peer in self.core.others() {
            let take = Transfer::Take { term, at };
            self.link.send(peer, Mail::Image(take));
        }
        self.plan.told(at, self.core.abreast());
        self.reach(self.applied)
    }

    /// Tells its leader, if it has another, that it takes no image any more.
    fn free(&mut self) {
        if let Some(leader) = self.core.leader().filter(|_| !self.leads()) {
            let (term, at) = (self.core.term(), self.applied);
            self.link
                .send(leader, Mail::Image(Transfer::Free { term, at }));
        }
    }

    /// Whether it leads its term.
    const fn leads(&self) -> bool {
        self.core.led_from().is_some()
    }

    /// Whether it may take an image now to put a snapshot in place of the
    /// entries applied. Its disk may not hold them all yet.
    fn may_take(&self) -> bool {
        let lets = self.core.compactable(self.applied);
        self.takes_none() && matches!(lets, Ok(()) | Err(CompactError::Undurable))
    }

    /// Whether it is taking no image.
    const fn takes_none(&self) -> bool {
        self.imaging.is_none() && self.imager.idle()
    }

    /// Applies the log up to where it is to take its next image, if that is
    /// not past `commit`, and takes it.
    fn reach(&mut self, commit: Index) -> Result<(), Stopped> {
        let Some(at) = self.plan.reached(commit) else {
            return Ok(());
        };
        self.apply(at)?;
        if self.applied == at && self.may_take() {
            self.take_image()?;
        }
        Ok(())
    }

    /// As [`Driver::compact`], but takes an image in place of the last
    /// snapshot's too, if that holds every entry applied; and none while a
    /// replica is fetching the last, unless much was logged since.
    fn renew(&mut self) -> Result<(), Stopped> {
        if self.puts_off() {
            return Ok(());
        }
        if self.applied > Index::ZERO
            && self.takes_none()
            && self.applied == self.core.snapshotted()
        {
            self.take_image()
        } else {
            self.compact()
        }
    }

    /// Has the machine take an image of the entries applied.
    fn take_image(&mut self) -> Result<(), Stopped> {
        let overtaken = self.images.overtaken(self.applied);
        overtaken.map_err(Stopped::Machine)?;
        let imaging = self.machine.hold(self.applied).map_err(Stopped::Machine)?;
        self.backlog.imaging();
        self.flow.takes(self.clock.now(), self.core.grew());
        self.plan.done();
        self.imaging = Some((self.applied, imaging));
        self.hand_image()
    }

    /// Hands the imager the image that the machine holds for it, once the disk
    /// holds the log that the image takes the place of.
    fn hand_image(&mut self) -> Result<(), Stopped> {
        let durable = self.core.durable();
        let Some((_, imaging)) = self.imaging.take_if(|(at, _)| *at <= durable) else {
            return Ok(());
        };
        match self.imager.hand(imaging)? {
            Handed::Taken(imaged) => self.imaged(imaged),
            Handed::Later => Ok(()),
        }
    }

    /// Puts a snapshot in place of the entries `imaged` holds, if the
    /// core still lets it; or the image in place of the last snapshot's.
    fn imaged(&mut self, imaged: Imaged<M::Image>) -> Result<(), Stopped> {
        self.imager.done();
        self.flow.took(self.clock.now());
        self.free();
        self.flow.keep_up(&mut self.machine, &self.imager)?;
        let Imaged::At(at, image) = imaged else {
            return Ok(());
        };
        if at == self.core.snapshotted() {
            self.images.renew(self.core.base(), image);
            return Ok(());
        }
        let Ok(step) = self.core.compact(at) else {
            return Ok(());
        };
        self.images.follow(self.core.base(), image);
        self.backlog.imaged();
        self.carry(step)
    }

    /// Offers `to` the image of the snapshot `base` the core of `term`
    /// sends it. Without one, it has the image taken, which the core sends
    /// with a later heartbeat: of what it applied so far, for what comes after
    /// in its log may commit only once `to` has the image.
    fn offer(&mut self, to: NodeId, term: Term, base: &Base) -> Result<(), Stopped> {
        if self.offered(to, term, base)? {
            return Ok(());
        }
        if self.applied == self.core.snapshotted() {
            // Its machine holds just the snapshot, as when it started.
            if self.takes_none() {
                self.take_image()?;
                let _taken_at_once = self.offered(to, term, base)?;
            }
            return Ok(());
        }
        if self.may_take() {
            self.take_together(self.applied)
        } else {
            Ok(())
        }
    }

    /// Sends `to` what the image it holds is made of, if that is of the
    /// snapshot `base`.
    fn offered(&mut self, to: NodeId, term: Term, base: &Base) -> Result<bool, Stopped> {
        let Some(held) = self.images.at(base.last()) else {
            return Ok(false);
        };
        let offer = held.offer(term).map_err(Stopped::Machine)?;
        self.core.offered(to, base);
        self.link.send(to, Mail::Image(offer));
        Ok(true)
    }

    /// Takes part of an image `from` another replica, or what it says of one.
    fn transfer(&mut self, from: NodeId, transfer: Transfer) -> Result<(), Stopped> {
        let (machine, now) = (&mut self.machine, self.clock.now());
        let member = (self.core.me(), self.core.others());
        let here = Here::new(member, self.core.term(), (self.applied, now));
        let heard = self
            .images
            .hear((from, transfer), &here, |size, at| machine.stage(size, at));
        let sends = match heard.map_err(Stopped::Machine)? {
            Heard::Takes(at) => {
                self.plan.agreed(at);
                if at < self.applied && self.takes_none() {
                    self.free();
                }
                return self.reach(self.applied);
            }
            Heard::Frees(at) => {
                self.plan.free(from, at);
                return Ok(());
            }
            Heard::Serves(sends) => {
                self.backlog.fetched(now);
                sends
            }
            Heard::Asks(sends) => sends,
            Heard::Has((leader, term), base) => {
                // The machine holds it: the core needs no image.
                return self.snapshot(leader, term, base);
            }
            Heard::Whole(leads, base, stage) => return self.restore(leads, base, stage),
        };
        for (to, sent) in sends {
            self.link.send(to, Mail::Image(sent));
        }
        Ok(())
    }

    /// Puts the image of the snapshot `base` in the machine's place, then
    /// the snapshot in the core's log.
    fn restore(
        &mut self,
        (from, term): (NodeId, Term),
        base: Base,
        stage: M::Stage,
    ) -> Result<(), Stopped> {
        let at = base.last().index();
        self.imaging = None;
        self.machine.relinquish().map_err(Stopped::Machine)?;
        self.machine.restore(stage, at).map_err(Stopped::Machine)?;
        self.applied = at;
        self.comparing = Comparing::from(at, self.machine.footprint());
        let image = self.machine.image(self.applied).map_err(Stopped::Machine)?;
        self.images.renew(base.clone(), image);
        self.backlog.restored();
        let machine = &self.machine;
        self.core.sweep(|id| machine.holds(id));
        self.replaced();
        self.snapshot(from, term, base)
    }

    /// Hands the core the snapshot `base` of the leader `from` of `term`.
    fn snapshot(&mut self, from: NodeId, term: Term, base: Base) -> Result<(), Stopped> {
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

    /// Applies the log up to `commit`, unless the machine fails at an entry:
    /// that one it did not apply, and the replica goes no further.
    fn apply(&mut self, commit: Index) -> Result<(), Stopped> {
        while self.applied < commit {
            let Some(index) = self.applied.next() else {
                return Ok(());
            };
            let Some(entry) = self.core.entry(index) else {
                return Ok(());
            };
            if let Some(trail) = &self.trail {
                trail.note(index, entry);
            }
            let term = entry.term();
            let (backlog, machine) = (&mut self.backlog, &mut self.machine);
            if self.entered.replace(term) != Some(term) {
                machine.enter(term);
            }
            let output = match entry.payload() {
                Payload::Command(command) | Payload::Firm(command) => {
                    backlog.applied(command);
                    Some(machine.apply(index, command).map_err(Stopped::Machine)?)
                }
                Payload::Fast(fast) => {
                    backlog.applied(fast.command());
                    Some(machine.apply_fast(index, fast).map_err(Stopped::Machine)?)
                }
                Payload::Drop(id) => {
                    machine.withhold(index, *id);
                    None
                }
                Payload::Change(members) => {
                    machine.change(index, members);
                    None
                }
                Payload::Blank => None,
            };
            self.applied = index;
            self.decide(index, term, output);
            let asked = self.comparing.applied(index, self.machine.footprint());
            self.say(asked);
        }
        Ok(())
    }

    /// Tells the proposals up to `index` what became of them, now that an
    /// entry of `term` committed there, which gave `output` if it was a
    /// command.
    fn decide(&mut self, index: Index, term: Term, mut output: Option<M::Output>) {
        // The disks of the others may hold a write before its own does.
        let later = index.next().map(|next| self.holding.split_off(&next));
        let done = std::mem::replace(&mut self.holding, later.unwrap_or_default());
        self.waiting.extend(done);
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

/// The ticker's thread, until `bell` rings or hangs up.
fn tick<L: Link, M: Machine>(bell: &Receiver<()>, pulse: Duration, shared: &Shared<L, M>) {
    let mut pause = pulse;
    while bell.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
        pause = shared.tick().unwrap_or(pulse);
        oleaph_idle::tidy();
    }
}

#[cfg(test)]
mod tests;
