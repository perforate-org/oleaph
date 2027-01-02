//! Shard replication on `oleaph-cft`, Oleaph DB's own Raft core: a shard's state as the
//! core's [`Machine`](oleaph_cft::Machine), the orders its log holds, the
//! post that carries its mail, and the replica that runs them.
//!
//! A replica runs as its [`Config::DRIVE`] says. In production on threads
//! of its own ([`Node::start`]), which sync its journal outside the
//! core's lock. In a deterministic simulation on none ([`Node::paced`]):
//! a task of the async runtime tells it the time every pulse, and whoever
//! hands it work, a proposal or mail, syncs its journal right after.
//!
//! A shard's log starts after the base its first state names
//! ([`machine::Held::founding`]): a founding or a split sows that state
//! on the replicas that start the shard, which elect a leader among
//! themselves; a replica that holds nothing takes the shard as the
//! leader's snapshot.

use oleaph_levels::Course;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use oleaph_aside::aside;
use oleaph_cft::{
    ChangeError, Edit, Fast, HandError, Handle, Index, Left, Node, NotLeader, Outcome, Pace, Part,
    Patience, Standing, Status, Syncs, Term, Ticket, Time, Trail, Trailed,
};
use oleaph_consensus::{
    Accepted, Duty, FastId, FastPath, GivenUp, Reads, Recorded, Replicated, Role, Route, Wait,
    Watched, Witnessed,
};
use oleaph_crypto::VerifyingKey;
use oleaph_feed::{Followable, Followed, Following, Legible, Looked, Unread};
use oleaph_graph::Swap;
use oleaph_metrics::{Exposition, Histogram, Label};
use oleaph_shard::{
    Admission, Applied, Halves, Reading, Shard, ShardId, ShardState, ShardStateOn, Split,
};
use oleaph_storage::{
    AnyMedium, Cause, Command, Deadline, Decision, Entered, Restrata, Room, Span, Spans, WriteBatch,
};
use oleaph_turns::Whose;
use oleaph_wal::Protection;

use super::load::{Busy, Load};
use oleaph_watches::Watches;
use openraft_rt::{AsyncRuntime as _, Instant as _};
use parking_lot::Mutex;

use crate::config::{Config, Drive, Settings};
use crate::error::{Error, Result};
use crate::network::Transport;
use crate::network::rpc::Card;
use crate::proposal::Proposal;
use crate::replica::txn::{Holder, Txn, misrouted, version};
use crate::replica::{COMMITS, FLUSH, Member, expose_shard, size};
use crate::types::{Answers, Flush, NodeId, Peer, Progress, Recall};

use self::admission::Admitting;
use self::machine::{Footing, Picture, ShardMachine};
pub(crate) use self::opening::Loaded;
use self::order::Order;
use self::pledge::Answered;
use self::post::{Directory, Post, Sender};
use self::waiters::{Touched, Waiters};

mod admission;
pub(crate) mod machine;
mod opening;
pub(crate) mod order;
pub(crate) mod pledge;
mod post;
pub(crate) mod store;
mod waiters;
pub(crate) mod ward;

/// How a node's replicas reach the others: through `transport`, at the
/// peers `directory` knows, telling them that they are reached at `me`.
#[derive(Debug, Clone)]
pub(crate) struct Reach<T> {
    transport: T,
    directory: Directory,
    me: Peer,
}

impl<T> Reach<T> {
    pub(crate) const fn new(transport: T, directory: Directory, me: Peer) -> Self {
        Self {
            transport,
            directory,
            me,
        }
    }
}

/// What a replica's machine gives for an order.
type Output = Applied;

/// One node's replica of one shard, on `oleaph-cft`.
#[derive(Debug)]
pub struct Replica<C: Config> {
    id: NodeId,
    shard: ShardId,
    handle: Handle<Output>,
    /// What syncs its journal and tells it the time, when the runtime
    /// drives it ([`Drive::Runtime`]); its own threads do otherwise.
    pace: Option<Pace>,
    /// How often its clock is read.
    pulse: Duration,
    /// The running node, until it stops.
    node: Mutex<Option<Node<Output>>>,
    /// How it syncs its log, and when it answers a write it leads.
    flush: Mutex<Flush>,
    machine: ShardMachine,
    directory: Directory,
    /// How long each proposal took from this replica, as the leader, to
    /// being committed and applied. Proposals that failed are not counted.
    commits: Histogram,
    /// How much of what it applied, as the leader, it knows that the disks of
    /// a quorum hold, however it syncs its own.
    firm: Mutex<Index>,
    /// Set once it holds a state it cannot lose, a committed entry, so
    /// that [`Replica::is_initialized`], which every call from another
    /// node asks, need not wait for its core from then on.
    committed: OnceLock<Committed>,
    /// The writes it proposed and the reads it served, as the leader: how
    /// busy the shard is, and where it would split evenly.
    load: Load,
    /// When `load` began counting, on the runtime's clock: the times it
    /// is told are from here.
    counting: RuntimeInstant<C>,
    /// What it answered past its shard's clock, as the leader.
    answered: Answered,
    /// The commands it takes while disks are behind, as the leader.
    admitting: Admitting,
    /// The callers that wait for keys to be written, as the leader.
    waiters: Waiters,
    /// What it applied lately, when its settings ask for it.
    trail: Option<Trail>,
    /// Whether the members had left it out as it opened.
    left: Left,
    /// What its disk had lost as it opened, if something.
    lost: Option<String>,
    config: std::marker::PhantomData<fn() -> C>,
}

/// That a replica's log holds a committed entry: it does from then on.
#[derive(Debug, Clone, Copy)]
struct Committed;

impl<C: Config> Replica<C> {
    /// Starts the replica of `member` that was `loaded`, as `settings` time
    /// it. It reaches the others as `reach` says.
    ///
    /// One whose disk lost a part of its journal or its state goes on with what
    /// is left, and takes the rest from the others: it neither votes nor
    /// counts as a holder of what it may have lost until then. If it starts a
    /// shard that a split made, `first` tells whether this node applies that
    /// split, of the shard and at the index named, for the first time.
    ///
    /// # Errors
    ///
    /// When its journal cannot be written now.
    pub(crate) fn start<T: Transport>(
        member: &Member,
        (loaded, first): (Loaded, impl FnOnce(ShardId, Index) -> bool),
        settings: &Settings,
        reach: Reach<T>,
    ) -> Result<Self> {
        let Reach {
            transport,
            directory,
            me,
        } = reach;
        let id = member.id();
        let (shard, sprout) = (loaded.shard(), loaded.sprout());
        let restored = loaded.restored(first)?;
        for (peer_id, peer) in restored.peers() {
            directory.learn(peer_id, &peer);
        }
        let machine = restored.machine().clone();
        let (left, lost) = (restored.left(), restored.lost());
        let election = settings.election();
        let patience = Patience::new(millis(election.start), millis(election.end));
        let config = oleaph_cft::Config::new(
            id,
            patience,
            millis(settings.heartbeat()),
            id.get() ^ shard.get(),
        );
        let pulse = config.pulse();
        let sender = Sender::new(shard, id, &me);
        let deadline = election.end;
        let post = Post::new::<C>(
            sender,
            (transport, directory.clone()),
            machine.clone(),
            deadline,
        );
        let start = restored
            .start(config, post, sprout)
            .compaction(settings.compaction())
            .waiting(settings.waiting());
        let trail = settings.trail().map(|bytes| Trail::new(bytes.get()));
        let start = match &trail {
            Some(trail) => start.trailing(trail.clone()),
            None => start,
        };
        let (node, pace) = match C::DRIVE {
            Drive::Threads => (Node::start(start).map_err(stopped)?, None),
            Drive::Runtime => {
                let (node, pace) = Node::paced(start, Ticks::<C>::default()).map_err(stopped)?;
                drop(C::Runtime::spawn(beat::<C>(
                    node.handle(),
                    pace.clone(),
                    pulse,
                )));
                (node, Some(pace))
            }
        };
        let handle = node.handle();
        Ok(Self {
            id,
            shard,
            handle,
            pace,
            pulse,
            node: Mutex::new(Some(node)),
            flush: Mutex::new(Flush::EachAppend),
            machine,
            directory,
            commits: Histogram::default(),
            firm: Mutex::new(Index::ZERO),
            committed: OnceLock::new(),
            load: Load::default(),
            counting: <RuntimeInstant<C> as openraft_rt::Instant>::now(),
            answered: Answered::nothing(),
            admitting: Admitting::default(),
            waiters: Waiters::default(),
            trail,
            left,
            lost,
            config: std::marker::PhantomData,
        })
    }

    /// The id of the node it runs on.
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// The id of the shard it replicates.
    pub const fn shard_id(&self) -> ShardId {
        self.shard
    }

    /// Hands it `mails` from `from`, reached at `peer`.
    pub(crate) fn deliver(&self, from: NodeId, card: &Card, mails: Vec<oleaph_cft::Mail>) {
        self.directory.introduce(from, card);
        for mail in mails {
            self.handle.deliver(from, mail);
        }
        self.synced();
    }

    /// Replicates `command` and applies it. Returns once a quorum holds it
    /// durably and this replica applied it: where it went and what it did.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica cannot take it,
    /// [`Error::Lost`] when it lost its lead to one whose log does not
    /// hold it, and [`Error::Discarded`] when it lost its lead before it
    /// learned whether it commits.
    pub(crate) async fn replicate(&self, command: Command) -> Result<(Index, Applied)> {
        self.replicate_after(command, None).await
    }

    /// Replicates `command` as [`Replicated::propose`] does, which followed
    /// from something at `seen` on another shard's clock: this shard's then
    /// shows no sooner a moment, as far as clocks may differ
    /// ([`Deadline::following`]).
    ///
    /// # Errors
    ///
    /// Those of [`Replicated::propose`].
    pub async fn propose_after(
        &self,
        command: Command,
        seen: Option<Deadline>,
    ) -> oleaph_consensus::Result<oleaph_storage::Outcome> {
        data(self.replicate_after(command, seen).await?.1)
    }

    /// Returns once the disks of a quorum hold all that this replica, the
    /// leader, applied before the call: no power loss takes that back, and
    /// another shard may go by it.
    ///
    /// # Errors
    ///
    /// Those of [`Replicated::propose`].
    pub async fn firm(&self) -> oleaph_consensus::Result<()> {
        let (applied, ()) = self.machine.read_applied(|_| ());
        if *self.firm.lock() < applied {
            let (index, _ticked) = self.replicate(Command::Tick).await?;
            let mut firm = self.firm.lock();
            *firm = index.max(*firm);
        }
        Ok(())
    }

    /// As [`Replica::replicate`], after `seen`, as
    /// [`Replica::propose_after`] says.
    async fn replicate_after(
        &self,
        command: Command,
        seen: Option<Deadline>,
    ) -> Result<(Index, Applied)> {
        let effect = Effect::of(&command);
        let touched = Touched::of(command.reach());
        let started = Instant::now();
        let seen = seen.max(command.follows());
        let proposal = self.admitted(Proposal::new(command, C::now())?).await;
        let ticket = self.stamped(proposal, seen, |order| match effect {
            Effect::Writes => self.handle.propose(order),
            Effect::Reshapes => self.handle.fence(order),
            Effect::Binds => self.handle.firm(order),
        })?;
        let ordered = self.ordered(ticket, started).await?;
        self.waiters.wrote(&touched);
        Ok(ordered)
    }

    /// Replicates `batch` and applies it. Returns once a quorum holds it
    /// durably and this replica applied it: the index it went to. Under
    /// [`Flush::Leader`] it returns as soon as this replica, the leader,
    /// appended it, if its state tells already that it applies.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica cannot take it,
    /// [`Error::Lost`] when it lost its lead to one whose log does not
    /// hold it, and [`Error::Discarded`] when it lost its lead before it
    /// learned whether it commits.
    /// [`Error::Misrouted`] when a key is not in the shard: it split
    /// meanwhile. Nothing is written.
    pub async fn write(&self, batch: WriteBatch) -> Result<u64> {
        if self.flush.lock().answers() == Answers::Appended {
            let (checked, admission) = self.machine.read_applied(|state| state.admits(&batch));
            if admission == Admission::Applies {
                return self.append(Command::Kv(batch), checked).await;
            }
        }
        let (index, applied) = self.replicate(Command::Kv(batch)).await?;
        let _version = version(applied)?;
        Ok(index.get())
    }

    /// Appends `command`, which applies to the state as this replica
    /// applied it up to `checked`, and returns once the leader appended
    /// it, or, if something since may change that, once it applied it.
    async fn append(&self, command: Command, checked: Index) -> Result<u64> {
        let touched = Touched::of(command.reach());
        let started = Instant::now();
        let seen = command.follows();
        let proposal = self.admitted(Proposal::new(command, C::now())?).await;
        let append = |order| self.handle.append(order, checked);
        let ticket = self.stamped(proposal, seen, append)?;
        let index = match ticket.await {
            Some(Outcome::Appended(at)) => at.index(),
            Some(Outcome::Applied(index, applied)) => {
                self.commits.record(started.elapsed());
                let _version = version(applied)?;
                index
            }
            other => return Err(self.failed(other.as_ref())),
        };
        self.caught_up().await;
        self.waiters.wrote(&touched);
        Ok(index.get())
    }

    /// Has `propose` propose `proposal`, encoded, stamped now, or to follow
    /// `seen`, and past every answer this replica gave as the leader
    /// ([`Answered`]). What it proposed it syncs.
    fn stamped<T>(
        &self,
        proposal: Proposal,
        seen: Option<Deadline>,
        propose: impl FnOnce(Vec<u8>) -> T,
    ) -> Result<T> {
        self.at_a_stamp(seen, |moment| {
            Ok(propose(Order::Command(proposal.at(moment)).encode()?))
        })
    }

    /// `proposal`, counted as a write in its load, once the replica takes as
    /// many bytes: its disk may be behind, or a quorum's. What others wait for
    /// does not wait.
    async fn admitted(&self, proposal: Proposal) -> Proposal {
        let load = proposal.load().filter(|_| !proposal.releases());
        let bytes = load.map_or(0, |(bytes, _)| bytes);
        let now = self.counting.elapsed();
        let allowed = self.handle.allowed().filter(|_| bytes > 0);
        let wait = self.admitting.wait(now, bytes, allowed);
        if !wait.is_zero() {
            C::Runtime::sleep(wait).await;
        }
        self.counted(proposal)
    }

    /// Has `propose` propose something stamped with the moment it is given,
    /// as [`Replica::stamped`] says.
    fn at_a_stamp<T>(
        &self,
        seen: Option<Deadline>,
        propose: impl FnOnce(Deadline) -> Result<T>,
    ) -> Result<T> {
        let now = C::now();
        let now = seen.map_or(now, |seen| now.following(seen));
        let stamp = self.answered.stamp(now);
        let ticket = propose(stamp.moment())?;
        drop(stamp);
        self.synced();
        Ok(ticket)
    }

    /// Waits until this replica's clock is where the shard's commands began
    /// to apply as its term did, past what earlier leaders pledged: whoever
    /// hears of a write then finds it as of the moment it hears.
    async fn caught_up(&self) {
        let wait = self.machine.pledge().behind(C::now());
        if !wait.is_zero() {
            C::Runtime::sleep(wait).await;
        }
    }

    /// `proposal`, counted as a write in its load: its encoded bytes, and
    /// the keys it reaches.
    fn counted(&self, proposal: Proposal) -> Proposal {
        if let Some((bytes, reach)) = proposal.load() {
            self.load.wrote(self.counting.elapsed(), bytes, reach);
        }
        proposal
    }

    /// Counts a read this replica serves, on keys from `reach`'s first to
    /// its last.
    pub fn served(&self, reach: oleaph_storage::Reach<'_>) {
        self.load.read(self.counting.elapsed(), Some(reach));
    }

    /// Waits until a write to one of `keys` applied here, as the leader,
    /// counting from the call, not from the first poll: a caller may read
    /// the keys after it asks and miss no write between. A replica that
    /// stops leading wakes no one; its callers wait out their time.
    pub fn written(&self, keys: &[Vec<u8>]) -> impl Future<Output = ()> + Send + 'static {
        self.waiters.wait(keys)
    }

    /// The leader of the shard, once this replica knows one: at once if
    /// it knows one now. `None` once it stopped.
    pub async fn led(&self) -> Option<NodeId> {
        self.handle.led().await
    }

    /// Waits until where its core stands changes from where it stands
    /// as this is called: its part or term, its log, what it committed or
    /// applied, or its members. The wait begins at the call, so a caller
    /// that looks at the replica after it misses no change.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`] once it stopped.
    pub fn changes(&self) -> impl Future<Output = Result<()>> + Send + 'static {
        let change = self.handle.status().map(|seen| self.handle.changed(&seen));
        async move {
            let changed = match change {
                Some(ticket) => ticket.await,
                None => None,
            };
            changed
                .map(drop)
                .ok_or_else(|| Error::Stopped("the replica stopped".into()))
        }
    }

    /// How busy the shard is now, on the runtime's clock, as this replica
    /// led it: the writes it proposed and the reads it served, and where it
    /// would split.
    pub fn busy(&self) -> Busy {
        self.load.busy(self.counting.elapsed())
    }

    /// Appends what `fast` makes at the moment it is given, a write on the
    /// fast path that applies to the state as this replica applied it up to
    /// `checked`: where it went once its disk holds it, and whose records of
    /// it count; or what it did, if this replica could not tell and waited
    /// until it applied it.
    async fn appended(
        &self,
        fast: impl FnOnce(Deadline) -> Result<Fast>,
        checked: Index,
    ) -> Option<Accepted> {
        let ticket = self
            .at_a_stamp(None, |moment| {
                Ok(self.handle.accept(fast(moment)?, checked))
            })
            .ok()?;
        match ticket.await {
            Some(Outcome::Held(at, witnesses)) => Some(Accepted::Appended {
                term: at.term().get(),
                index: at.index().get(),
                needed: witnesses.needed(),
                witnesses: witnesses
                    .voters()
                    .iter()
                    .map(|(voter, incarnation)| (*voter, incarnation.get()))
                    .collect(),
            }),
            Some(Outcome::Applied(_, applied)) => data(applied).ok().map(Accepted::Applied),
            _ => None,
        }
    }

    /// Takes the seed of its shard, now written, as the state on its disk, if
    /// the replica opened before that was.
    pub(crate) fn seed(&self) -> Result<()> {
        self.machine.seed()
    }

    /// Splits the shard at `at` into the new shard `right`, whose replicas
    /// start where this shard's members are. Returns the two halves.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when the split does not apply to the shard as
    /// it is now, and otherwise as [`Replica::replicate`].
    pub(crate) async fn split(&self, at: &[u8], right: ShardId) -> Result<Halves> {
        let epoch = self.machine.read(|state| state.shard().epoch());
        let proposal = Proposal::split(Split::new(at, right, epoch))?;
        let members = self.core()?.settling();
        // The new shard's replica here stands at once, before the
        // others, which vote at once: this one leads the split.
        let nursery = self.machine.nursery();
        nursery.stand(right);
        let started = Instant::now();
        let order = |moment| {
            let order = Order::Split(moment, proposal, members).encode()?;
            // The registry goes by it once it applied.
            Ok(self.handle.firm(order))
        };
        let ordered = match self.at_a_stamp(None, order) {
            Ok(ticket) => self.ordered(ticket, started).await,
            Err(error) => Err(error),
        };
        if !matches!(ordered, Ok((_, Applied::Split(_)))) {
            nursery.sit(right);
        }
        match ordered? {
            (_, Applied::Split(halves)) => Ok(halves),
            (_, Applied::Misrouted(shard)) => Err(Error::Misrouted {
                shard: Box::new(shard),
            }),
            (_, Applied::Locked) => Err(Error::Locked),
            (_, Applied::Data(_) | _) => Err(Error::Raft("a split applied as a command".into())),
        }
    }

    /// Replicates `order`, which reshapes nothing, and waits until this
    /// replica applied it, counting how long it took in its commits.
    async fn order(&self, order: &Order) -> Result<(Index, Applied)> {
        let started = Instant::now();
        let ticket = self.handle.propose(order.encode()?);
        self.synced();
        self.ordered(ticket, started).await
    }

    /// Waits until this replica applied the order `ticket` tells of,
    /// proposed at `started`, counting how long it took in its commits.
    async fn ordered(
        &self,
        ticket: Ticket<Outcome<Output>>,
        started: Instant,
    ) -> Result<(Index, Applied)> {
        match ticket.await {
            Some(Outcome::Applied(index, applied)) => {
                self.commits.record(started.elapsed());
                self.caught_up().await;
                Ok((index, applied))
            }
            other => Err(self.failed(other.as_ref())),
        }
    }

    /// Whether it holds a state yet: one it was seeded with, a snapshot it
    /// received, or entries it applied. A replica that mail opened holds
    /// none until the leader sends it a snapshot.
    pub fn is_initialized(&self) -> bool {
        if self.committed.get().is_some() {
            return self.handle.runs();
        }
        let Some(status) = self.handle.status() else {
            return false;
        };
        if status.commit() != Index::ZERO {
            let _set = self.committed.set(Committed);
        }
        status.last().index() > Index::ZERO
    }

    /// What it applied after `index`, if anything, up to `bytes` bytes of
    /// it, when its settings have it keep that ([`Settings::trailing`]).
    pub(crate) fn trailed(&self, index: Index, bytes: u64) -> Option<Trailed> {
        self.trail.as_ref()?.after(index, bytes)
    }

    /// The term of the entry it applied at `index`, if it keeps it still
    /// ([`Settings::trailing`]).
    pub(crate) fn trailed_term(&self, index: Index) -> Option<Term> {
        self.trail.as_ref()?.term(index)
    }

    /// How many bytes of what it applied it keeps for the archive, which may
    /// not hold them yet: none, unless its settings have it keep them
    /// ([`Settings::trailing`]).
    #[must_use]
    pub fn unarchived(&self) -> u64 {
        self.trail.as_ref().map_or(0, Trail::bytes)
    }

    /// Lets go of what it keeps of the entries up to `index`: the archive
    /// holds them.
    pub(crate) fn archived(&self, index: Index) {
        if let Some(trail) = &self.trail {
            trail.forget(index);
        }
    }

    /// Gives a copy of the shard's state to `put`, a chunk at a time: see
    /// [`ShardMachine::picture`].
    pub(crate) fn picture<T: Default>(
        &self,
        put: impl FnMut(&mut T, Vec<u8>) -> std::io::Result<()>,
    ) -> std::io::Result<(Picture, T)> {
        self.machine.picture(put)
    }

    /// A copy in memory of the shard's state as this replica applied it.
    ///
    /// # Errors
    ///
    /// [`Error::Medium`] when the keys cannot be read.
    pub fn copied(&self) -> Result<ShardState> {
        self.machine
            .read(|state| state.to_memory().map_err(Error::Medium))
    }

    /// The course its shard is on, as far as it applied.
    #[must_use]
    pub fn course(&self) -> Course {
        self.machine.course()
    }

    /// Has the shard take `course`, which the registry decided on, unless it
    /// is none to take from the one it is on. Only the leader can.
    ///
    /// # Errors
    ///
    /// As `Replica::split`.
    pub async fn take_course(&self, course: Course) -> Result<()> {
        let started = Instant::now();
        // By another level a write may apply otherwise.
        let ticket = self.handle.fence(Order::Course(course).encode()?);
        self.synced();
        self.ordered(ticket, started).await.map(drop)
    }

    /// Moves this replica's keys a step towards keeping the keys of the
    /// spans `paged` in pages alone and of the rest as many in memory as
    /// `room` holds: call it again while it says [`Restrata::Going`]. Where
    /// it says [`Restrata::Unsettled`], it has begun to write an image of
    /// its state, and settles once that is done.
    ///
    /// # Errors
    ///
    /// When the replica's pages cannot be made, or its keys cannot be
    /// read or kept.
    pub fn restrata(&self, paged: &Spans, room: Room) -> Result<Restrata> {
        let restrata = self.machine.restrata((paged, room))?;
        if restrata == Restrata::Unsettled {
            self.handle.renew();
        }
        Ok(restrata)
    }

    /// Brings into memory some of the keys that are to lie there by `paged`
    /// and `room`, as [`Self::restrata`] does, but reads them while entries
    /// apply: settled once memory holds them all, whatever else is left for
    /// [`Self::restrata`]. Where its pages change meanwhile, it takes such
    /// a step instead. It blocks while it reads them.
    ///
    /// # Errors
    ///
    /// As [`Self::restrata`].
    pub fn bring_back(&self, paged: &Spans, room: Room) -> Result<Restrata> {
        match self.machine.bring_back((paged, room))? {
            None => Ok(Restrata::Settled),
            Some(Entered::Taken) => Ok(Restrata::Going),
            Some(Entered::Stale) => self.restrata(paged, room),
        }
    }

    /// Lets go from memory of pages of this replica's graph that were not
    /// looked at since the last call, until they take no more than `room`
    /// bytes: they go to `swap`, and come back when they are looked at.
    /// Entries apply between steps. It blocks while it writes them.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    pub fn shed_graph(&self, swap: &Arc<Swap>, room: u64) -> Result<()> {
        self.machine.shed_graph(swap, room)
    }

    /// Makes this replica sync its log as `flush` says from now on: after
    /// each append, or every so often, counting what its log holds in
    /// memory as held. A replica that crashes while it syncs every so
    /// often comes back forgetful.
    pub fn set_flush(&self, flush: Flush) {
        let syncs = flush.period().map_or(Syncs::EachWrite, Syncs::Every);
        *self.flush.lock() = flush;
        self.handle.keep(syncs);
    }

    /// Makes this replica protect the entries its log writes from now on
    /// as `protection` says: with a checksum each, or also signed with
    /// this node's key, batch by batch, so that a change to the log on
    /// disk is found when it is opened.
    pub fn protect(&self, protection: Protection) {
        self.handle.protect(protection);
    }

    /// Writes an image of its state now, however little changed since the
    /// last, if nothing keeps it from it: so that [`Replica::footing`] goes
    /// on where few writes come.
    pub fn compact(&self) {
        self.handle.compact();
    }

    /// Whether it applies the entry at `index` for the first time, as far as
    /// its disk tells (see [`Status::first_applies`]).
    pub(crate) fn first_applies(&self, index: Index) -> bool {
        self.core().is_ok_and(|status| status.first_applies(index))
    }

    /// Whether this replica's log holds every entry it acknowledged.
    #[must_use]
    pub fn recall(&self) -> Recall {
        match self.core().map(|status| status.recall()) {
            Ok(oleaph_cft::Recall::Forgetful) => Recall::Forgetful,
            Ok(
                oleaph_cft::Recall::Damaged | oleaph_cft::Recall::Empty | oleaph_cft::Recall::Lost,
            ) => Recall::Lost,
            Ok(oleaph_cft::Recall::Whole | oleaph_cft::Recall::Founding | _) | Err(_) => {
                Recall::Whole
            }
        }
    }

    /// Where this replica stands.
    #[must_use]
    pub fn status(&self) -> super::Status {
        let Ok(core) = self.core() else {
            return super::Status {
                role: Role::Stopped,
                term: 0,
                leader: None,
                last_log: None,
                applied: None,
                snapshot: None,
                recall: self.recall(),
            };
        };
        let role = match core.standing() {
            Standing::Leader => Role::Leader,
            Standing::Candidate | Standing::PreCandidate => Role::Candidate,
            Standing::Follower if core.part(self.id) == Part::Voter => Role::Follower,
            Standing::Follower | _ => Role::Learner,
        };
        let snapshotted = Some(core.snapshotted().get()).filter(|&index| index > 0);
        super::Status {
            role,
            term: core.term().get(),
            leader: core.leader(),
            last_log: Some(core.last().index().get()),
            applied: Some(core.applied().get()),
            snapshot: snapshotted,
            recall: self.recall(),
        }
    }

    /// While this replica leads, how many of the entries it committed the
    /// disk of `peer` lacks, as far as it heard. It lacks none itself.
    #[must_use]
    pub fn behind(&self, peer: NodeId) -> Option<u64> {
        let core = self.core().ok()?;
        if peer == self.id {
            return (core.standing() == Standing::Leader).then_some(0);
        }
        let committed = core.commit().get();
        core.matched(peer)
            .map(|matched| committed.saturating_sub(matched.get()))
    }

    /// Adds what this replica is doing to `out`, labelled by its shard:
    /// whether it leads, its term, its log positions, the shard's size and
    /// how long its commits took.
    pub(crate) fn expose(&self, out: &mut Exposition) {
        let shard = [Label::new("shard", &self.shard.get())];
        let Ok(status) = self.core() else {
            return;
        };
        let gauges = [
            u64::from(status.standing() == Standing::Leader),
            status.term().get(),
            status.last().index().get(),
            status.applied().get(),
        ];
        let size = self.machine.read(|state| size(state.into()).ok());
        expose_shard(out, &shard, gauges, size);
        let held = self.flush.lock().period().unwrap_or_default();
        out.value(
            &FLUSH,
            &shard,
            u64::try_from(held.as_millis()).unwrap_or(u64::MAX),
        );
        out.histogram(&COMMITS, &shard, &self.commits);
    }

    /// Runs `read` against the state as this replica applied it, which
    /// may lag the shard.
    pub fn read_local<R>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> R) -> R {
        self.machine.read(read)
    }

    /// Runs `follow` against the state as this replica applied it, with
    /// the keys of `following` it changed since who follows those last ran it:
    /// [`Followed::Everything`]
    /// the first time, and whenever the state was replaced by an image or
    /// split since, so that the follower starts over from the state it
    /// gets. Keys are kept from the first call until
    /// [`Replica::unfollow_changes`]. The state does not change while
    /// `follow` runs, so it should only read.
    ///
    /// The search index of a replica follows its changes this way.
    pub fn follow_changes<R>(
        &self,
        following: Following,
        follow: impl FnOnce(&ShardStateOn<AnyMedium>, Followed) -> R,
    ) -> R {
        self.machine.follow(following, follow)
    }

    /// Stops keeping the keys of `following` this replica changes for a
    /// follower.
    pub fn unfollow_changes(&self, following: Following) {
        self.machine.unfollow(following);
    }

    /// Adds `id`, reached as `peer`, as a learner: once every replica can
    /// reach it, the leader starts sending it the log, or its snapshot. It
    /// does not vote. Returns once the change committed;
    /// [`Replica::progress`] then tells when it caught up. One that is a
    /// learner already stays one, reached as `peer` from now on: whoever
    /// did not hear that it was added, or added it to only some shards,
    /// asks again.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica does not lead, and
    /// [`Error::Raft`] while another change is under way.
    pub async fn add_learner(&self, id: NodeId, peer: Peer) -> Result<u64> {
        let (met, _) = self.order(&Order::Meet(id, peer)).await?;
        let settled = self.settled_members();
        if settled.is_some_and(|all| all.peer(id).is_some() && !all.votes(id)) {
            return Ok(met.get());
        }
        self.edit(Edit::Learn(id)).await
    }

    /// How far `id` is from holding everything the leader committed.
    pub fn progress(&self, id: NodeId) -> Progress {
        let Ok(status) = self.core() else {
            return Progress::Unknown;
        };
        if status.leader() != Some(self.id) {
            return Progress::Unknown;
        }
        progress(&status, id)
    }

    /// Makes the learner `id` a voter, once it caught up.
    ///
    /// # Errors
    ///
    /// [`Error::NotCaughtUp`] when `id` is not a learner that caught up,
    /// and otherwise as [`Replica::add_learner`].
    pub async fn promote(&self, id: NodeId) -> Result<u64> {
        self.may_vote(id)?;
        self.edit(Edit::Vote(id)).await
    }

    /// `Ok` if the learner `id` caught up, as far as this leader heard.
    fn may_vote(&self, id: NodeId) -> Result<()> {
        match self.progress(id) {
            Progress::CaughtUp => Ok(()),
            Progress::Unknown => Err(self.not_leader()),
            progress @ (Progress::Stranger | Progress::Voter | Progress::Behind { .. }) => {
                Err(Error::NotCaughtUp { node: id, progress })
            }
        }
    }

    /// Removes `id`, voter or learner. Once the change commits, `id` gets
    /// no more entries and its votes no longer count.
    ///
    /// # Errors
    ///
    /// As [`Replica::add_learner`], and [`Error::Raft`] when `id` is the
    /// last voter.
    pub async fn remove(&self, id: NodeId) -> Result<u64> {
        self.edit(Edit::Leave(id)).await
    }

    /// As the leader, hands its lead to the voter `to`: it takes no write
    /// from now on, and `to` stands at once, without waiting out this
    /// leader's lease, once its log holds all of this leader's. If `to`
    /// does not catch up within the patience of an election, this replica
    /// leads on.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when it does not lead, and [`Error::Raft`]
    /// when `to` is no other voter or the shard is not settled.
    pub async fn hand_over(&self, to: NodeId) -> Result<()> {
        let ticket = self.handle.hand_over(to);
        self.synced();
        match ticket.await {
            Some(Ok(())) => Ok(()),
            Some(Err(HandError::NotLeader(
                NotLeader::Follows(leader) | NotLeader::Handing(leader),
            ))) => Err(Error::NotLeader {
                leader: Some(leader),
            }),
            Some(Err(HandError::NotLeader(_))) => Err(self.not_leader()),
            Some(Err(refused)) => Err(Error::Raft(Box::new(refused))),
            None => Err(Error::Stopped("the replica stopped".into())),
        }
    }

    /// Makes `edit` to the members. A change of voters goes on to the new
    /// voters alone by itself once it commits; this waits until that
    /// commits too, while it leads, so that the next change can start.
    async fn edit(&self, edit: Edit) -> Result<u64> {
        let ticket = self.handle.edit(edit);
        self.synced();
        let index = match ticket.await {
            Some(Outcome::Committed(index)) => index,
            other => return Err(self.failed(other.as_ref())),
        };
        loop {
            let status = self.core()?;
            if status.settled() || status.leader() != Some(self.id) {
                return Ok(index.get());
            }
            C::Runtime::sleep(self.pulse).await;
        }
    }

    /// How far back the replica goes if it starts again now, with the
    /// members its log settled on. `None` while a change of members is under
    /// way, as far as it knows, and once it stopped.
    #[must_use]
    pub fn footing(&self) -> Option<Footing> {
        // Before the members: what is on the disk only goes on.
        let imprint = self.machine.imprint();
        let status = self.core().ok().filter(Status::settled)?;
        Some(imprint.among(status.everyone(), status.changed().get()))
    }

    /// Makes the learner `by`, once it caught up, vote in place of `gone`,
    /// which is no member from then on, in one change: the shard never
    /// counts on more voters than it did before.
    ///
    /// # Errors
    ///
    /// As [`Replica::promote`].
    pub async fn replace(&self, gone: NodeId, by: NodeId) -> Result<u64> {
        self.may_vote(by)?;
        self.edit(Edit::Replace { gone, by }).await
    }

    /// Asks the shard's members, those its log names and `others`, whether
    /// they still name it, unless it leads. Once their leader says that a
    /// committed change left it out, the store it is in removes its state.
    pub fn inquire(&self, others: impl IntoIterator<Item = (NodeId, Peer)>) {
        let others = others
            .into_iter()
            .map(|(id, peer)| {
                self.directory.learn(id, &peer);
                id
            })
            .collect();
        self.handle.inquire(others);
        self.synced();
    }

    /// Whether it stopped as the members left it out and it dropped its
    /// log: its state is to be removed.
    pub(crate) fn dropped(&self) -> bool {
        self.handle.dropped()
    }

    /// Has it alone hold what `wrote` does and nothing else, which nobody
    /// wrote, as memory that fails may: only a simulation does so.
    ///
    /// # Errors
    ///
    /// When `wrote` cannot be written.
    pub fn errs(&self, wrote: WriteBatch) -> Result<()> {
        self.machine.errs(wrote)
    }

    /// Whether it stopped as it came to another state than most of the
    /// others, which it is to take theirs for.
    #[must_use]
    pub fn astray(&self) -> bool {
        self.handle.astray()
    }

    /// As the leader, those whose state is not its own, while no majority
    /// holds the same one: nobody can tell then which is right.
    #[must_use]
    pub fn unlike(&self) -> BTreeSet<NodeId> {
        let status = self.handle.status();
        status.map_or_else(BTreeSet::new, |status| status.unlike().clone())
    }

    /// What broke it, if it stopped by itself: its disk failed, say, or
    /// its log holds what this release cannot read. It serves the shard
    /// no more: its store opens another in its place.
    #[must_use]
    pub fn broke(&self) -> Option<String> {
        self.handle.broke()
    }

    /// Whether the members had left it out as it opened.
    pub(crate) const fn left(&self) -> Left {
        self.left
    }

    /// What its disk had lost as it opened, if it had: the replica takes it
    /// from the others.
    pub(crate) fn lost(&self) -> Option<&str> {
        self.lost.as_deref()
    }

    /// Whether it holds a state, and lacks nothing that its disk lost.
    pub(crate) fn is_whole(&self) -> bool {
        self.is_initialized() && self.recall() != Recall::Lost
    }

    /// The leader it knows of, itself included.
    pub(crate) fn leader(&self) -> Option<NodeId> {
        self.core().ok()?.leader()
    }

    /// Whether the others of its shard can go on without it and give it back
    /// what its disk lost: one of them leads, or they follow it.
    pub(crate) fn is_replaceable(&self) -> bool {
        self.core()
            .is_ok_and(|status| status.everyone().len() > 1 && status.leader().is_some())
    }

    /// Whether it still runs.
    pub(crate) fn runs(&self) -> bool {
        self.handle.runs()
    }

    /// Every voter and learner its log names, committed or not: none
    /// once it stopped.
    pub(crate) fn everyone(&self) -> BTreeSet<NodeId> {
        self.handle
            .members()
            .map(|members| members.everyone())
            .unwrap_or_default()
    }

    /// Whether its log names `id` a member, committed or not, and its node
    /// reaches it by `key`.
    pub(crate) fn lists(&self, id: NodeId, key: &VerifyingKey) -> bool {
        let member = self.handle.members().is_some_and(|all| all.includes(id));
        member && self.peer(id).is_some_and(|peer| peer.key().key() == key)
    }

    /// The members of the shard as this replica's log names them, unless
    /// a change of members is under way.
    #[must_use]
    pub fn settled_members(&self) -> Option<oleaph_consensus::Members> {
        let settled = self.core().ok()?.settled();
        settled.then(|| Replicated::members(self))
    }

    /// Where `id` is reached, if its node knows, or else as the shard
    /// names it: a replica that joined after the shard named its members
    /// learns where they are only as it applies what named them.
    pub(crate) fn peer(&self, id: NodeId) -> Option<Peer> {
        self.directory.reach(id, &self.machine)
    }

    /// Syncs what it queued, when the runtime drives it: its own threads
    /// do otherwise.
    fn synced(&self) {
        if let Some(pace) = &self.pace {
            pace.sync();
        }
    }

    /// Waits until this replica, the leader, applied everything proposed to
    /// it before.
    async fn applied_through(&self) -> Result<()> {
        let ticket = self.handle.read_through();
        self.synced();
        match ticket.await {
            Some(Outcome::Readable(_)) => Ok(()),
            other => Err(self.failed(other.as_ref())),
        }
    }

    /// Where its core stands.
    ///
    /// # Errors
    ///
    /// [`Error::Stopped`] once it stopped.
    fn core(&self) -> Result<Status> {
        self.handle
            .status()
            .ok_or_else(|| Error::Stopped("the replica stopped".into()))
    }

    /// Stops it: as a crash would, losing what it did not sync, or
    /// syncing what it wrote first.
    pub(crate) fn shutdown(&self, stop: super::Stop) -> Result<()> {
        if stop == super::Stop::AsACrash {
            // A node on threads of its own stops, syncing what it wrote:
            // only a simulation crashes one.
            if let Some(pace) = &self.pace {
                pace.crash();
            }
        }
        self.node
            .lock()
            .take()
            .map_or(Ok(()), |node| match node.stop() {
                // It did what it was told.
                Ok(()) | Err(oleaph_cft::Stopped::Dropped) => Ok(()),
                Err(failure) => Err(stopped(failure)),
            })
    }

    /// The error of a proposal, change or read that came to `outcome`.
    fn failed<O>(&self, outcome: Option<&Outcome<O>>) -> Error {
        match outcome {
            Some(Outcome::Refused(NotLeader::Follows(leader) | NotLeader::Handing(leader))) => {
                Error::NotLeader {
                    leader: Some(*leader),
                }
            }
            Some(Outcome::Refused(NotLeader::Unknown)) => self.not_leader(),
            // Lost to a leader whose log does not hold it: it never commits.
            Some(Outcome::Lost) => Error::Lost {
                leader: self.handle.status().and_then(|status| status.leader()),
            },
            Some(Outcome::Unknown) => Error::Discarded {
                leader: self.handle.status().and_then(|status| status.leader()),
            },
            Some(Outcome::Declined(ChangeError::NotLeader(
                NotLeader::Follows(leader) | NotLeader::Handing(leader),
            ))) => Error::NotLeader {
                leader: Some(*leader),
            },
            Some(Outcome::Declined(declined)) => Error::Raft(Box::new(*declined)),
            Some(Outcome::NotFounded(unfounded)) => Error::Raft(Box::new(*unfounded)),
            Some(Outcome::Applied(..) | Outcome::Committed(_) | Outcome::Readable(_) | _) => {
                Error::Raft("an outcome of another kind of request".into())
            }
            None => Error::Stopped("the replica stopped".into()),
        }
    }

    /// Waits until the state reflects every write that returned before: this
    /// replica leads, and its lease or a quorum's answer makes sure no other
    /// leader committed anything.
    async fn readable(&self) -> oleaph_consensus::Result<()> {
        match self.handle.read().await {
            Some(Outcome::Readable(_)) => Ok(()),
            other => Err(self.failed(other.as_ref()).into()),
        }
    }

    fn not_leader(&self) -> Error {
        Error::NotLeader {
            leader: self.handle.status().and_then(|status| status.leader()),
        }
    }
}

impl<C: Config> Holder for Replica<C> {
    fn state<T>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> T) -> T {
        self.machine.read(read)
    }

    async fn commit(&self, command: Command) -> Result<Applied> {
        self.replicate(command).await.map(|(_, applied)| applied)
    }
}

impl<C: Config> Replicated for Replica<C> {
    type Medium = AnyMedium;
    type Txn<'replica> = Txn<'replica, Self>;

    fn node(&self) -> NodeId {
        self.id
    }

    /// The shard as this replica last applied it.
    fn shard(&self) -> Shard {
        self.machine.read(|state| state.shard().clone())
    }

    fn moment(&self) -> Deadline {
        C::now()
    }

    const READS: Reads = Reads::Linearizable;

    /// Here when this replica leads, else the leader it knows of.
    fn route(&self) -> Route {
        match self.core().ok().and_then(|status| status.leader()) {
            Some(leader) if leader == self.id => Route::Here,
            Some(leader) => Route::Leader(leader),
            None => Route::Unknown,
        }
    }

    /// Mine while this replica leads.
    fn duty(&self) -> Duty {
        if self.route() == Route::Here {
            Duty::Mine
        } else {
            Duty::Others
        }
    }

    fn members(&self) -> oleaph_consensus::Members {
        let Ok(status) = self.core() else {
            return oleaph_consensus::Members::new(BTreeSet::new(), BTreeMap::new(), 0);
        };
        let peers = status
            .everyone()
            .into_iter()
            .filter_map(|id| Some((id, self.peer(id)?)))
            .collect();
        oleaph_consensus::Members::new(status.voters(), peers, status.changed().get())
    }

    /// Starts a transaction that reads the newest version this shard
    /// committed, as [`Replicated::read`] makes sure of.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica is not the leader.
    async fn begin(&self) -> oleaph_consensus::Result<Self::Txn<'_>> {
        let read_at = Replicated::read(self, |state| state.kv().version()).await?;
        Ok(Txn::new(self, self.shard(), read_at))
    }

    /// Runs `read` against a state that reflects every write that returned
    /// before this call. The state holds the keys of the shard's span only.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica is not the leader.
    async fn read<R: Send>(
        &self,
        read: impl FnOnce(Reading<'_, AnyMedium>) -> R + Send,
    ) -> oleaph_consensus::Result<R> {
        self.readable().await?;
        Ok(self.machine.read(|state| read(Reading::from(state))))
    }

    /// Runs `read` on a copy of the state, if the keys are in memory alone,
    /// and on a thread of its own, if the replica has threads, which those who
    /// ask take turns at.
    async fn read_apart<R: Send + 'static>(
        &self,
        whose: Whose,
        read: impl FnOnce(Reading<'_, AnyMedium>) -> R + Send + 'static,
    ) -> oleaph_consensus::Result<R> {
        self.readable().await?;
        let copy = self.machine.read(ShardStateOn::share);
        let work = move || read(Reading::from(&copy).copied());
        match C::DRIVE {
            Drive::Runtime => Ok(work()),
            Drive::Threads => aside(whose, work)
                .await
                .map_err(|stopped| Error::Stopped(stopped.into()).into()),
        }
    }

    /// Has every command from now on stamped past `moment`, waits until it
    /// applied those before, and vouches for it as far as its log holds a
    /// pledge of it. A moment a little ahead of its own clock it waits for;
    /// it does nothing for one further ahead.
    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        let Some(wait) = pledge::until(moment, C::now()) else {
            return Ok(Deadline::ZERO);
        };
        if !wait.is_zero() {
            C::Runtime::sleep(wait).await;
        }
        let pledged = self.machine.pledge().upto();
        if let Some(next) = self.answered.next_pledge(C::now(), pledged) {
            // Nobody waits for it alone: it applies with what is below.
            drop(
                self.handle
                    .propose(Order::Pledge(next).encode().map_err(Error::from)?),
            );
            self.synced();
        }
        self.answered.answer(moment);
        self.applied_through().await?;
        // A leader change may have lost the pledge it asked for.
        if self.machine.pledge().upto() < moment {
            return Ok(Deadline::ZERO);
        }
        Ok(moment)
    }

    async fn propose(&self, command: Command) -> oleaph_consensus::Result<oleaph_storage::Outcome> {
        data(self.replicate(command).await?.1)
    }
}

impl<C: Config> Recorded for Replica<C> {
    fn changed(
        &self,
        time: (Deadline, Deadline),
        pledged: Deadline,
    ) -> Result<oleaph_feed::History, oleaph_feed::Error> {
        self.machine.history(time, pledged)
    }
}

impl<C: Config> Followable for Replica<C> {
    fn of(&self) -> Shard {
        self.shard()
    }

    fn follow(&self, following: Following, follow: &mut dyn FnMut(&dyn Legible, Followed)) {
        self.follow_changes(following, |state, followed| follow(state, followed));
    }

    fn look(&self, look: &mut dyn FnMut(&dyn Legible)) {
        self.read_local(|state| look(state));
    }

    fn words_in(&self, span: &Span) -> std::result::Result<Looked, Unread> {
        self.read_local(|state| Looked::at(state, span))
            .map_err(|_| Unread)
    }

    fn unfollow(&self, following: Following) {
        self.unfollow_changes(following);
    }
}

impl<C: Config> Watched for Replica<C> {
    fn watches(&self) -> Option<Arc<Watches>> {
        Some(self.machine.watches())
    }
}

impl<C: Config> FastPath for Replica<C> {
    /// Appends `batch` on the fast path. It answers once this replica,
    /// the leader, holds it durably, if `wait` lets it, its state as it
    /// applied the log tells already that the batch applies, and it can tell
    /// whose records count, as it cannot while the voters change; otherwise
    /// once it applied it.
    async fn accept(
        &self,
        id: FastId,
        given_up: GivenUp,
        batch: WriteBatch,
        wait: Wait,
    ) -> oleaph_consensus::Result<Accepted> {
        let (checked, admission) = self.machine.read_applied(|state| state.admits(&batch));
        let keys = keys(&batch);
        let touched = Touched::of(oleaph_storage::Reach::of(keys.iter().map(Vec::as_slice)));
        // A write of nothing only names the writes given up on, before a
        // write that goes another way.
        let proposal = if batch.is_empty() {
            Proposal::nothing(C::now())?
        } else {
            self.admitted(Proposal::new(Command::Kv(batch), C::now())?)
                .await
        };
        let fast = |moment| {
            let fast = ordered(id, keys.clone(), proposal.clone().at(moment))?;
            Ok(fast.giving_up(given_up.clone()))
        };
        let early = wait == Wait::Appended && admission == Admission::Applies;
        if early && let Some(appended) = self.appended(&fast, checked).await {
            self.caught_up().await;
            self.waiters.wrote(&touched);
            return Ok(appended);
        }
        let ticket = self.at_a_stamp(None, |moment| Ok(self.handle.settle(fast(moment)?)))?;
        let accepted = match ticket.await {
            Some(Outcome::Applied(_, applied)) => Accepted::Applied(data(applied)?),
            other => return Err(self.failed(other.as_ref()).into()),
        };
        self.caught_up().await;
        self.waiters.wrote(&touched);
        Ok(accepted)
    }

    /// Records `batch` as a witness. A batch that is not quick to apply,
    /// such as one whose values expire, it declines.
    async fn witness(&self, id: FastId, batch: WriteBatch) -> oleaph_consensus::Result<Witnessed> {
        if !batch.lasts() {
            return Ok(Witnessed::Declined);
        }
        let ticket = self.handle.witness(fast(id, batch, C::now())?);
        match ticket.await {
            Some(oleaph_cft::Witnessed::Recorded { term, incarnation }) => {
                Ok(Witnessed::Recorded {
                    term: term.get(),
                    incarnation: incarnation.get(),
                })
            }
            Some(
                oleaph_cft::Witnessed::Clashes(_)
                | oleaph_cft::Witnessed::Leads
                | oleaph_cft::Witnessed::Outside
                | _,
            ) => Ok(Witnessed::Declined),
            None => Err(Error::Stopped("the replica stopped".into()).into()),
        }
    }
}

/// `batch` as the write `id` on the fast path, ordered at `now`: the
/// keys it touches, and the order the machine applies.
fn fast(id: FastId, batch: WriteBatch, now: Deadline) -> Result<Fast> {
    let keys = keys(&batch);
    ordered(id, keys, Proposal::new(Command::Kv(batch), now)?)
}

/// `proposal`, which touches `keys`, as the write `id` on the fast path.
fn ordered(id: FastId, keys: Vec<Vec<u8>>, proposal: Proposal) -> Result<Fast> {
    Ok(Fast::new(id, keys, Order::Command(proposal).encode()?))
}

/// The keys `batch` touches, which a write on the fast path names.
fn keys(batch: &WriteBatch) -> Vec<Vec<u8>> {
    batch.ops().iter().map(|op| op.key().to_vec()).collect()
}

/// What applying a command did to the shard's data.
fn data(applied: Applied) -> oleaph_consensus::Result<oleaph_storage::Outcome> {
    match applied {
        Applied::Data(outcome) => Ok(outcome),
        Applied::Misrouted(shard) => Err(misrouted(shard).into()),
        Applied::Split(_) | _ => Err(Error::Raft("a command applied as a split".into()).into()),
    }
}

/// What an order may do to the orders after it.
#[derive(Debug, Clone, Copy)]
enum Effect {
    /// Nothing: whether a write applies stays as it was.
    Writes,
    /// It may change whether a write applies: it splits the shard, or
    /// changes who may write the shard.
    Reshapes,
    /// Another shard goes by it, or by what came before it: it is a step of
    /// a transaction across shards, which may lock keys, or of handing keys
    /// over, it runs what another shard sent, or it is a tick. Were it taken
    /// back by a power loss, the two would hold a transaction by half, or one
    /// have a message that the other never sent.
    Binds,
}

impl Effect {
    fn of(command: &Command) -> Self {
        match command {
            Command::Kv(_)
            | Command::Txn(_)
            | Command::Whole(_)
            | Command::Script(_)
            | Command::Outcalled(_)
            | Command::Mailed(_)
            | Command::Graph(_) => Self::Writes,
            Command::Call(call) => match call.cause() {
                // The handler runs on the shard that asked: taken back, it
                // is handed the answer again.
                None | Some(Cause::Answer(_)) => Self::Writes,
                // Once it is answered, another shard forgets the message it
                // delivers, or goes by what it replied to a daemon.
                Some(Cause::Message(_) | Cause::Daemon(_) | _) => Self::Binds,
            },
            // The primary keeps what it decided until a step to collect it,
            // which binds, came after this on every shard: a shard that a
            // power loss takes this from still holds its part prepared, and
            // learns again how the transaction came out.
            Command::Decide(decide) if matches!(decide.decision(), Decision::Committed(_)) => {
                Self::Writes
            }
            Command::Prepare(_)
            | Command::Ahead(_)
            | Command::Decide(_)
            | Command::Collect(_)
            | Command::Hand(_)
            | Command::Tick => Self::Binds,
            // A command this does not know may lock keys too.
            Command::Install(_) | _ => Self::Reshapes,
        }
    }
}

/// How far `id` is from holding what a leader, which says `status`,
/// committed.
fn progress(status: &Status, id: NodeId) -> Progress {
    match status.part(id) {
        Part::Voter => return Progress::Voter,
        Part::Stranger => return Progress::Stranger,
        Part::Learner | _ => {}
    }
    let matched = status.matched(id).unwrap_or(Index::ZERO).get();
    let committed = status.commit().get();
    if matched >= committed {
        Progress::CaughtUp
    } else {
        Progress::Behind { matched, committed }
    }
}

/// `duration` in whole milliseconds.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Tells `handle`'s replica the time every `pulse`, and when it waits for
/// that, and syncs its journal, until it stops.
async fn beat<C: Config>(handle: Handle<Output>, pace: Pace, pulse: Duration) {
    let mut pause = pulse;
    loop {
        C::Runtime::sleep(pause).await;
        if handle.status().is_none() {
            return;
        }
        pause = pace.tick().unwrap_or(pulse);
        pace.sync();
    }
}

/// The instants of `C`'s runtime.
type RuntimeInstant<C> = <<C as Config>::Runtime as openraft_rt::AsyncRuntime>::Instant;

/// The runtime's clock, from when the replica started.
struct Ticks<C: Config>(RuntimeInstant<C>);

impl<C: Config> Default for Ticks<C> {
    fn default() -> Self {
        Self(<RuntimeInstant<C> as openraft_rt::Instant>::now())
    }
}

impl<C: Config> oleaph_cft::Clock for Ticks<C> {
    fn now(&self) -> Time {
        Time::from_millis(millis(self.0.elapsed()))
    }
}

fn stopped(stopped: oleaph_cft::Stopped) -> Error {
    Error::Stopped(Box::new(stopped))
}

#[cfg(test)]
mod tests;
