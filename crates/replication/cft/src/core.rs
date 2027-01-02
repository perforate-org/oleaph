//! One replica of a shard: Raft as a deterministic state machine, which
//! `specs/raft/raft.qnt` models.

mod arrears;
mod config;
mod disk;
mod peers;
mod poll;
mod refusal;
mod role;
mod sending;
mod staged;
mod step;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trace;
mod witness;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_consensus::NodeId;

use self::arrears::Arrears;
pub(crate) use self::arrears::{Lot, Stow, Unshelved};
#[cfg(test)]
pub(crate) use self::config::Flow;
use self::config::Waits;
pub use self::config::{Config, Patience};
use self::disk::Disk;
pub use self::disk::WriteId;
use self::peers::{Ack, Emptied, Peers, Told};
use self::poll::Poll;
pub use self::refusal::{ChangeError, CompactError, FoundError, HandError, NotLeader, ReadError};
use self::role::{Handing, Heard, Role, Wait};
pub use self::role::{Sprout, Standing};
use self::sending::{Prompt, Sending};
use self::staged::{Arrival, Staged};
pub use self::step::{
    Ballot, Event, Hard, Keeping, Outgoing, Parts, Proposed, Recall, Request, Snapshot, Step,
    Until, Write,
};
use self::witness::{Gathered, Pool};
pub use self::witness::{Witnessed, Witnesses};
use crate::log::{Base, Entry, Log, Merged, Payload};
use crate::log::{Fast, FastId, Testimony};
use crate::members::{Members, superquorum};
use crate::message::{self, Answer, Append, Ask, Message, Plea, Reach, Verdict, Voice};
pub use crate::position::Time;
use crate::position::{Incarnation, Index, Position, Term};

/// One replica of a shard: Raft, with a leader that sends entries before
/// its own disk holds them.
///
/// - **Elections.** A follower that hears nothing from a leader for its
///   patience asks the voters whether they would vote for it in the next
///   term (pre-vote), and stands in it once a quorum would. A voter votes
///   once a term, and only for a candidate whose log is at least as up to
///   date as its own. A quorum of votes makes the candidate the leader of
///   its term, which appends a blank entry. A follower neither votes nor
///   would until it stopped waiting for its leader itself, and reads no
///   request for votes, not even its term: a replica cut off from the
///   others pushes nobody's term up, and a quorum that heard from a leader
///   elects no other until each of them waited its patience.
/// - **Replication.** The leader sends each new entry to its followers at
///   once and writes it to its own disk beside them, not before. A
///   follower that takes entries acknowledges only what its disk holds.
/// - **Commit.** The leader commits an entry of its own term once a
///   quorum's disks hold it, its own counted only as far as its disk
///   holds its log, and every entry before it with it.
/// - **Members.** A change of members is an entry, which a replica takes
///   as soon as its log holds it. A change of voters goes through a joint
///   entry, under which a quorum is a majority of the old voters and of
///   the new; once it commits, [`Core::settle`] appends the new voters
///   alone, and once that commits, steps down a leader it leaves out.
/// - **Reads.** A leader stamps each append with its clock, and a
///   follower echoes the latest stamp it took. While a quorum's stamps
///   are younger than the least patience, less a heartbeat and an eighth
///   for clocks read late or running at different rates, none of them
///   votes for another, so no other leader can commit anything: once it
///   has committed an entry of its term, the leader answers reads from
///   its own state ([`Core::read`]). A leader that no quorum heard for
///   the longest patience steps down.
/// - **Snapshots.** A replica puts a snapshot of its machine in place of
///   the entries it has committed and applied ([`Core::compact`]). A
///   follower that lacks entries its leader no longer holds gets the
///   leader's snapshot instead, unless its disk holds the snapshot's last
///   entry, when it learns only that it is committed. Between snapshots
///   a replica lets go from memory of the entries it applied that every
///   member's disk holds, as the leader tells ([`Core::shed`]): its log
///   starts after them, as if a snapshot ended there.
///
/// - **Leaving.** A replica that the members left out asks whether they
///   did ([`Core::inquire`]), and once the leader of a committed change
///   says so, drops its log ([`Snapshot::Dropped`]). It keeps its term, its
///   vote and where its log ended, by which it votes on: without them it
///   would vote for a replica that never heard of the change, and the old
///   voters could elect a leader that lacks what is committed since. One
///   that never asked, and whose members bring it back, drops its log
///   before it takes that change: what its snapshot
///   needs beside the log may be gone, as others kept no such thing for it.
///
/// - **The fast path (CURP).** A replica witnesses a write that touches
///   no key of another write it holds ([`Core::witness`]); the leader
///   appends one at once ([`Core::accept`]). A write a superquorum of
///   replicas recorded in the term of the leader that appended it is
///   done before it commits: a voter sends its records with its vote, and
///   a new leader appends, after its blank entry, each write enough of its
///   voters hold and its log lacks, and reads nothing before those commit.
///   `witness` holds the records, which a replica forgets once it
///   commits their write.
///
/// The core reads no clock and does no I/O: each [`Event`] returns a
/// [`Step`] for the driver to carry out, which says what to write, what
/// to send and how far to apply.
#[derive(Debug)]
pub struct Core {
    config: Config,
    hard: Hard,
    log: Log,
    /// As the leader, what followers need yet of what went before it.
    arrears: Arrears,
    /// The members the log's last change names, and its index (0 for
    /// none).
    members: Members,
    changed: Index,
    disk: Disk,
    /// While it goes from a loose log to a synced one: counting its disk
    /// already, it stays loose on disk until the disk holds its log up to
    /// here, which it may have acknowledged from memory.
    tightening: Option<Index>,
    /// While it is not whole, how much of the log its disk has to hold for
    /// it to be, once a leader that heard from its incarnation told: as
    /// much as that leader held then.
    healing: Option<Index>,
    /// Entries that cut its log, until those came that make up for it.
    staged: Staged,
    role: Role,
    commit: Index,
    /// Its records of writes on the fast path, as a witness.
    pool: Pool,
    now: Time,
    /// When it last knew of a leader, itself or another.
    led: Time,
    deadline: Time,
    waits: Waits,
}

impl Core {
    /// A replica that starts with an empty log.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self::recover(config, Hard::default(), Base::default(), Vec::new())
    }

    /// A replica that starts from what its disk held: its term and vote,
    /// its snapshot's base and the entries after it. The snapshot is
    /// committed. If it kept its log loose, it may have lost entries it
    /// acknowledged: it forgot. From a disk that held nothing its term and
    /// vote are the default, in an incarnation it was never in
    /// ([`Hard::incarnated`]): an empty replica cannot tell whether it was in
    /// an earlier one.
    #[must_use]
    pub fn recover(config: Config, hard: Hard, base: Base, entries: Vec<Entry>) -> Self {
        let log = Log::new(base, entries);
        // The founder led, and its disk holds what made it whole. So it may
        // have counted entries since: as a loose one, it forgot them.
        let led = log.last().term() != Term::ZERO;
        let hard = if hard.recall() == Recall::Founding && led {
            hard.kept(hard.keeping(), Recall::Whole)
        } else {
            hard
        };
        let hard = hard.restarted();
        let disk = Disk::new(log.last_index());
        let waits = Waits::new(config.seed());
        let commit = log.start();
        let mut core = Self {
            config,
            hard,
            log,
            arrears: Arrears::default(),
            members: Members::none(),
            changed: Index::ZERO,
            disk,
            tightening: None,
            healing: None,
            staged: Staged::default(),
            role: Role::follower(None, Wait::Waiting),
            commit,
            pool: Pool::default(),
            now: Time::default(),
            led: Time::default(),
            deadline: Time::default(),
            waits,
        };
        core.rebase();
        core.wait();
        core
    }

    /// Learns, as [`Core::recover`] started it, that its machine applied the
    /// log up to `applied` before it stopped: those entries committed, as
    /// far as its disk still holds them. A leader that did not know so would
    /// put no snapshot in place of what only its machine holds, and commit
    /// nothing if the others wait for that snapshot.
    pub fn resume(&mut self, applied: Index) {
        self.commit_to(applied.min(self.log.last_index()));
    }

    /// Starts it, as [`Core::recover`] did from a disk that held nothing
    /// but the seed of a new shard, as `sprout` says. No leader of the
    /// shard heard from it, so it echoed no stamp that a lease counts on:
    /// it need not wait its patience before it votes.
    pub fn sprout(&mut self, sprout: Sprout) {
        if let Role::Follower { wait, .. } = &mut self.role {
            *wait = Wait::Over;
        }
        if sprout == Sprout::Stands {
            self.deadline = self.now;
        }
    }

    /// Its term.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.hard.term()
    }

    /// The part it plays in its term.
    #[must_use]
    pub const fn standing(&self) -> Standing {
        self.role.standing()
    }

    /// The leader of its term, once known.
    #[must_use]
    pub const fn leader(&self) -> Option<NodeId> {
        match self.role {
            Role::Follower { leader, .. } => leader,
            Role::PreCandidate { .. } | Role::Candidate { .. } => None,
            Role::Leader { .. } => Some(self.config.me()),
        }
    }

    /// As the leader, where the first entry of its term sits: the entries
    /// before it are earlier leaders', those from it on its own.
    #[must_use]
    pub const fn led_from(&self) -> Option<Index> {
        match self.role {
            Role::Leader { first, .. } => Some(first),
            Role::Follower { .. } | Role::PreCandidate { .. } | Role::Candidate { .. } => None,
        }
    }

    /// How far it knows the log is committed.
    #[must_use]
    pub const fn commit(&self) -> Index {
        self.commit
    }

    /// Where its log ends.
    #[must_use]
    pub fn last(&self) -> Position {
        self.log.last()
    }

    /// How much of its log its disk holds.
    #[must_use]
    pub const fn durable(&self) -> Index {
        self.disk.durable()
    }

    /// How it keeps its log, as a crash would find it.
    #[must_use]
    pub const fn keeping(&self) -> Keeping {
        self.hard.keeping()
    }

    /// What it knows of what it acknowledged.
    #[must_use]
    pub const fn recall(&self) -> Recall {
        self.hard.recall()
    }

    /// How much of its log it counts as held: what its disk holds, or,
    /// while it keeps it loose, all of it before the first firm entry its
    /// disk does not hold ([`Entry::is_firm`]).
    fn held(&self) -> Index {
        match (self.hard.keeping(), self.tightening) {
            (Keeping::Loose, None) => self.disk.loose(self.log.last_index()),
            (Keeping::Synced, _) | (Keeping::Loose, Some(_)) => self.disk.durable(),
        }
    }

    /// How much of its log it counts itself for as the leader: nothing while
    /// it may have voted for a candidate of a later term, and lost that vote.
    fn counted(&self) -> Index {
        match self.hard.recall().voice() {
            Voice::Counts => self.held(),
            Voice::Idle => Index::ZERO,
        }
    }

    /// Keeps its log as `keeping` says from now on. Loose, it counts its
    /// log in memory once its disk records that it does, so that a crash
    /// finds it forgetful. Synced, it counts its disk at once, and is no
    /// longer loose on disk once the disk holds what it may have counted
    /// from memory.
    pub fn keep(&mut self, keeping: Keeping) -> Step {
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        match keeping {
            Keeping::Loose => {
                self.tightening = None;
                self.hard = self.hard.kept(Keeping::Loose, self.hard.recall());
                self.advance();
                self.acknowledge(Prompt::Growth, &mut step);
            }
            Keeping::Synced => match (self.hard.keeping(), self.tightening) {
                (Keeping::Loose, None) => {
                    self.tightening = Some(self.log.last_index());
                    self.tighten();
                }
                (Keeping::Synced, _) | (Keeping::Loose, Some(_)) => {}
            },
        }
        step.close(before, self.hard, self.commit)
    }

    /// Is no longer loose on disk once the disk holds what it may have
    /// counted from memory before it tightened.
    fn tighten(&mut self) {
        let Some(upto) = self.tightening else {
            return;
        };
        if self.disk.durable() >= upto.min(self.log.last_index()) {
            self.tightening = None;
            self.hard = self.hard.kept(Keeping::Synced, self.hard.recall());
        }
    }

    /// Which replica it is.
    #[must_use]
    pub const fn me(&self) -> NodeId {
        self.config.me()
    }

    /// Whether it stepped down, or never led, and is none of the members
    /// its log names, or none once the change under way is over: a leader
    /// that is past the change sends it nothing, not even that the change
    /// committed, so it may learn of no more commits.
    #[must_use]
    pub fn left_out(&self) -> bool {
        !matches!(self.role, Role::Leader { .. }) && !self.members.left().includes(self.me())
    }

    /// Whether it has known of no leader for so long that it may never
    /// learn what became of its log's end: a quorum of the shard may be
    /// gone for good.
    #[must_use]
    pub fn forsaken(&self) -> bool {
        self.leader().is_none() && self.now >= self.led.after(self.config.forsaken())
    }

    /// The members its log's last change names.
    #[must_use]
    pub const fn members(&self) -> &Members {
        &self.members
    }

    /// Every member besides itself.
    pub(crate) fn others(&self) -> BTreeSet<NodeId> {
        self.members.besides(self.me())
    }

    /// A copy of its members, unless `known` names them already.
    #[must_use]
    pub fn members_unlike(&self, known: &Members) -> Option<Members> {
        (self.members != *known).then(|| self.members.clone())
    }

    /// The index of the change its members come from, 0 for none.
    #[must_use]
    pub const fn changed(&self) -> Index {
        self.changed
    }

    /// While it leads, how much of its log each other member's disk
    /// holds, as far as it heard; otherwise nobody's.
    #[must_use]
    pub fn matched(&self) -> BTreeMap<NodeId, Index> {
        let peers = self.role.peers().into_iter();
        peers.flat_map(Peers::held).collect()
    }

    /// The entry at `index`, unless its snapshot holds it or it let it go
    /// from memory ([`Core::shed`]).
    #[must_use]
    pub fn entry(&self, index: Index) -> Option<&Entry> {
        self.log.get(index)
    }

    /// Where its log in memory starts: where its snapshot ends, unless it
    /// let entries after that go ([`Core::shed`]).
    #[must_use]
    pub fn base(&self) -> Base {
        self.log.snapshot()
    }

    /// The index of the last entry its snapshot holds.
    #[must_use]
    pub const fn snapshotted(&self) -> Index {
        self.log.snapshotted()
    }

    /// Its term and vote.
    #[must_use]
    pub const fn hard(&self) -> Hard {
        self.hard
    }

    /// Puts a snapshot of its machine, which has applied the log up to
    /// `upto`, in place of those entries. The step's
    /// [`Snapshot::Taken`] tells the driver to keep the image it took
    /// there and let the log on disk drop them.
    ///
    /// # Errors
    ///
    /// [`CompactError`] if a snapshot holds the log up to `upto` already,
    /// or the log is not known committed up to there, or its disk does
    /// not hold it.
    pub fn compact(&mut self, upto: Index) -> Result<Step, CompactError> {
        self.compactable(upto)?;
        let start = self.log.snapshot();
        let gone = self.log.compact(upto).ok_or(CompactError::Held)?;
        self.leave_behind(start, gone);
        let (base, tail) = self.log.to_parts();
        let mut step = Step::default();
        step.put(Snapshot::Taken { base, tail });
        Ok(step)
    }

    /// Whether [`Core::compact`] would put a snapshot in place of the
    /// log up to `upto` now.
    ///
    /// # Errors
    ///
    /// As [`Core::compact`].
    pub fn compactable(&self, upto: Index) -> Result<(), CompactError> {
        if upto > self.commit {
            return Err(CompactError::Uncommitted);
        }
        if upto > self.disk.durable() {
            return Err(CompactError::Undurable);
        }
        if upto <= self.snapshotted() {
            return Err(CompactError::Held);
        }
        if self.log.absences(self.config.me(), upto).gone().is_some() {
            return Err(CompactError::Left);
        }
        if !self.log.may_end(upto) {
            return Err(CompactError::Opening);
        }
        Ok(())
    }

    /// Lets go from memory of the entries its machine applied, up to
    /// `applied`, that every member's disk holds: nobody asks for them
    /// again. Its own disk keeps them until its next snapshot. While it
    /// keeps its log loose, so may the others, whose disks lack what they
    /// say they hold: it lets go of nothing.
    pub fn shed(&mut self, applied: Index) {
        if self.hard.keeping() == Keeping::Synced {
            let upto = applied.min(self.commit).min(self.disk.durable());
            let start = self.log.snapshot();
            let gone = self.log.shed(upto, self.config.me());
            self.leave_behind(start, gone);
        }
    }

    /// As the leader, keeps what followers need yet of `gone`, which went from
    /// the front of its log as that started at `start`.
    fn leave_behind(&mut self, start: Base, gone: Vec<Entry>) {
        if !gone.is_empty() {
            let flow = self.config.flow();
            self.arrears.take(start, gone, self.needed(), flow);
        }
    }

    /// What its driver is to do next with stretches of the log from before
    /// its start, asked after each event: it keeps those that followers need
    /// yet, but not all in memory, and lets go of the others.
    pub(crate) fn stows(&mut self) -> Vec<Stow> {
        if self.arrears.is_empty() {
            return Vec::new();
        }
        let reads = self.role.peers().map(|peers| peers.reads(self.now));
        let reads = reads.unwrap_or_default();
        let flow = self.config.flow();
        let stows = self.arrears.settle(self.needed(), &reads, flow);
        self.give_up();
        stows
    }

    /// Has the followers that cannot use the snapshot they take any more take
    /// the newest.
    fn give_up(&mut self) {
        if let Role::Leader { peers, .. } = &mut self.role {
            let (start, arrears) = (self.log.start(), &self.arrears);
            peers.give_up(self.now, |at| at >= start || arrears.after(at).is_some());
        }
    }

    /// Hears what came of `Stow::Put` of the stretch `name`.
    pub(crate) fn stowed(&mut self, name: Lot, put: Result<(), Unshelved>) {
        self.arrears.stowed(name, put);
    }

    /// Hears what came of `Stow::Get` of the stretch `name`, and sends it to
    /// the followers that wait for it.
    pub(crate) fn fetched(&mut self, name: Lot, got: Result<Vec<Entry>, Unshelved>) -> Step {
        self.arrears.fetched(name, got.ok());
        let mut step = Step::default();
        self.replicate_all(Prompt::Growth, &mut step);
        step
    }

    /// As the leader, the index after which a follower needs the log yet.
    fn needed(&self) -> Option<Index> {
        self.role.peers()?.needs(self.now)
    }

    /// Notes that its machine's image of the snapshot `base` was offered to
    /// `peer`: while that takes it, the leader keeps the log after it, and
    /// goes on sending it that snapshot, whichever it took since.
    pub fn offered(&mut self, peer: NodeId, base: &Base) {
        if let Role::Leader { peers, .. } = &mut self.role {
            peers.offered(peer, base.clone());
        }
    }

    /// Where the snapshots end whose images it sends followers, as the leader:
    /// those it [offered](Self::offered) them, as far as it has all of the log
    /// after them.
    #[must_use]
    pub fn awaited(&self) -> Vec<Position> {
        let peers = self.role.peers().into_iter();
        peers.flat_map(Peers::awaited).collect()
    }

    /// How many bytes the commands past its last snapshot take.
    #[must_use]
    pub const fn grew(&self) -> u64 {
        self.log.grew()
    }

    /// As the leader, those up now that hold its log past its last snapshot, and
    /// so take their images as it does.
    #[must_use]
    pub fn abreast(&self) -> BTreeSet<NodeId> {
        let abreast = |peers: &Peers| peers.abreast(self.now, self.snapshotted()).collect();
        self.role.peers().map(abreast).unwrap_or_default()
    }

    /// Takes one event.
    pub fn handle(&mut self, event: Event) -> Step {
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        match event {
            Event::Tick(now) => self.tick(now, &mut step),
            Event::Received { from, message } => {
                if from != self.config.me()
                    && let Some(snapshot) = self.receive(from, message, &mut step)
                {
                    step.put(snapshot);
                }
            }
            Event::Synced(id) => self.synced(id, &mut step),
        }
        step.close(before, self.hard, self.commit)
    }

    /// As the leader, appends `commands` to the log, in order and in one
    /// write, and sends them to every follower in one message each. Returns
    /// where they went: they commit there, if they commit.
    ///
    /// # Errors
    ///
    /// [`NotLeader`] if it does not lead its term.
    pub fn propose<I>(&mut self, commands: I) -> Result<(Proposed, Step), NotLeader>
    where
        I: IntoIterator<Item: Into<Arc<[u8]>>>,
    {
        let commands = commands.into_iter().map(Into::into);
        self.submit(commands.map(Request::Command))
    }

    /// As the leader, appends `requests` to the log, in order and in one
    /// write, as [`Core::propose`] does commands, and records each write
    /// on the fast path among them in its term (see [`Core::accept`]).
    ///
    /// # Errors
    ///
    /// [`NotLeader`] if it does not lead its term.
    pub fn submit<I>(&mut self, requests: I) -> Result<(Proposed, Step), NotLeader>
    where
        I: IntoIterator<Item = Request>,
    {
        self.leads()?;
        let term = self.hard.term();
        let mut testimony = Vec::new();
        let payloads: Vec<Payload> = requests
            .into_iter()
            .map(|request| match request {
                Request::Command(command) => Payload::Command(command),
                Request::Firm(command) => Payload::Firm(command),
                Request::Fast(fast) => {
                    self.pool.accept(fast.clone(), term, self.now);
                    testimony.push(Testimony::new(fast.clone(), term));
                    Payload::Fast(fast)
                }
            })
            .collect();
        let (proposed, mut step) = self.put_forward(payloads);
        for record in testimony {
            step.record(record);
        }
        Ok((proposed, step))
    }

    // ------------------------------------------------------------------
    // The fast path (CURP): it witnesses writes, the leader appends them,
    // a new leader takes back those that may be done, and a replica
    // forgets a write once it committed it. `witness` holds the
    // records.
    // ------------------------------------------------------------------
    /// As a witness, records `fast` in its term unless it holds another
    /// write of one of its keys. The writer counts the record if the term
    /// is that of the leader that appended the write.
    pub fn witness(&mut self, fast: Fast) -> Witnessed {
        if matches!(self.role, Role::Leader { .. }) {
            return Witnessed::Leads;
        }
        if !self.members.votes(self.config.me()) {
            return Witnessed::Outside;
        }
        match self.pool.witness(fast, self.hard.term(), self.now) {
            Ok(term) => Witnessed::Recorded {
                term,
                incarnation: self.hard.incarnation(),
            },
            Err(other) => Witnessed::Clashes(other),
        }
    }

    /// As the leader, whose records make a write on the fast path that its
    /// disk holds done. `None` when it cannot tell, and the write is done
    /// only once it commits: while a change of the members is under way or
    /// no entry of its term is committed, when it hands its lead over or
    /// votes no more itself, and when it heard from too few of the others in
    /// its term.
    #[must_use]
    pub fn witnesses(&self) -> Option<Witnesses> {
        let me = self.config.me();
        let peers = self.role.peers()?;
        if !self.settled() || self.members.is_joint() || !self.members.votes(me) {
            return None;
        }
        let heard = peers.holding(&self.members);
        let needed = superquorum(self.members.voters().count()).saturating_sub(1);
        Witnesses::of(heard, needed)
    }

    /// Takes back the records of writes on the fast path its disk held,
    /// as it starts. Those of writes it commits again it forgets again.
    pub fn remember(&mut self, testimony: Vec<Testimony>) {
        for record in testimony {
            let (fast, term) = record.into_parts();
            self.pool.accept(fast, term, self.now);
        }
    }

    /// Forgets the records of writes on the fast path its machine holds
    /// already, by `held`: those of a snapshot it took from a leader, whose
    /// entries it never commits itself.
    pub fn sweep(&mut self, held: impl Fn(FastId) -> bool) {
        self.pool.retain(|id| !held(id));
    }

    /// Its records of writes on the fast path, as a witness.
    #[must_use]
    pub fn testimony(&self) -> Vec<Testimony> {
        self.pool.testimony()
    }

    /// As the leader, appends `fast` to the log and records it in its
    /// term, whatever it holds: the witnesses turn down a write of a key
    /// another write they hold touches. The step's testimony holds the
    /// record, which the disk keeps with the entry: the leader counts
    /// among the superquorum once both are durable.
    ///
    /// # Errors
    ///
    /// [`NotLeader`] if it does not lead its term.
    pub fn accept(&mut self, fast: Fast) -> Result<(Proposed, Step), NotLeader> {
        self.submit([Request::Fast(fast)])
    }

    /// The writes on the fast path a new leader takes back from the records
    /// of the voters that elected it: each that enough of them hold and
    /// its log neither holds nor drops.
    fn take_back(&self, gathered: Gathered) -> Vec<Fast> {
        let held = self.log.fast();
        gathered
            .recovered(&self.members)
            .into_iter()
            .filter(|fast| !held.contains(&fast.id()))
            .collect()
    }

    /// Whether its log drops the write `id` on the fast path, of the
    /// entries it holds in memory: as the leader, it appends it no more
    /// as a write done on the fast path.
    #[must_use]
    pub fn drops(&self, id: FastId) -> bool {
        self.log.drops(id)
    }

    /// As the leader, drops each write of `writes` its log neither holds
    /// nor drops, which a follower in `term` told it it held a record of
    /// for long: its writer reached the witnesses but not the leader, so
    /// the write is not done, and it never will be.
    fn drop_unheard(&mut self, term: Term, writes: Vec<FastId>, step: &mut Step) {
        if term != self.hard.term() || !matches!(self.role, Role::Leader { .. }) {
            return;
        }
        let held = self.log.fast();
        let drops: Vec<Payload> = writes
            .into_iter()
            .filter(|id| !held.contains(id))
            .map(Payload::Drop)
            .collect();
        if drops.is_empty() {
            return;
        }
        let _last = self.append(drops, step);
        self.replicate_all(Prompt::Growth, step);
        self.advance();
    }

    /// As a follower of `leader` in `term`, tells it of the records it
    /// held for long, or last told of long ago.
    fn tell_unheard(&mut self, leader: NodeId, term: Term, step: &mut Step) {
        let Some(before) = self.now.as_millis().checked_sub(self.config.unheard()) else {
            return;
        };
        let writes = self.pool.unheard(Time::from_millis(before), self.now);
        if !writes.is_empty() {
            step.send(leader, Message::Unheard { term, writes });
        }
    }

    /// Commits up to `upto`, if that is further, and forgets the records
    /// of the writes on the fast path that commit with it, and, once a
    /// leader's blank entry commits, those made in earlier terms: every
    /// write done before its term committed before it.
    fn commit_to(&mut self, upto: Index) {
        if upto <= self.commit {
            return;
        }
        let count = upto.since(self.commit);
        for entry in self.log.after(self.commit).iter().take(count) {
            match entry.payload() {
                Payload::Fast(fast) => self.pool.forget(fast.id()),
                Payload::Drop(id) => self.pool.forget(*id),
                Payload::Blank => self.pool.forget_before(entry.term()),
                Payload::Command(_) | Payload::Firm(_) | Payload::Change(_) => {}
            }
        }
        self.commit = upto;
    }

    /// As the leader, appends `payloads` in one write and sends them.
    fn put_forward(&mut self, payloads: impl IntoIterator<Item = Payload>) -> (Proposed, Step) {
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        let after = self.log.last_index();
        let last = self.append(payloads, &mut step);
        self.replicate_all(Prompt::Growth, &mut step);
        self.advance();
        let proposed = Proposed::new(self.hard.term(), after, last);
        (proposed, step.close(before, self.hard, self.commit))
    }

    /// Founds a new shard with the voters `voters`: appends the log's
    /// first entry, of term 0, the change to them. Call it on one replica
    /// of the shard, once, before any other holds anything: the others
    /// start empty, members of nothing, vote for it as the one that founds
    /// the shard, and take the entry from the first leader, which only this
    /// replica can be, with its blank entry, which commits both.
    ///
    /// # Errors
    ///
    /// [`FoundError::NoVoters`] if `voters` is empty, and
    /// [`FoundError::Founded`] if its log holds an entry or a snapshot, or
    /// it knows of a shard it was in.
    pub fn found(&mut self, voters: BTreeSet<NodeId>) -> Result<Step, FoundError> {
        if voters.is_empty() {
            return Err(FoundError::NoVoters);
        }
        // One that stopped before its disk held the first entry founds again.
        let new = matches!(self.hard.recall(), Recall::Empty | Recall::Founding);
        if self.log.last_index() != Index::ZERO || !new {
            return Err(FoundError::Founded);
        }
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        self.recalls(Recall::Founding);
        let first = Entry::new(
            Term::ZERO,
            Payload::Change(Members::new(voters, BTreeSet::new())),
        );
        let _index = self.log.push(first.clone());
        self.recount(Index::ZERO);
        let id = self.disk.write(Index::ZERO, std::slice::from_ref(&first));
        step.write(Write::new(id, Index::ZERO, vec![first]));
        Ok(step.close(before, self.hard, self.commit))
    }

    /// As the leader, starts a change to the voters `voters` and the
    /// learners `learners` (a learner that is also a voter counts as a
    /// voter): a joint entry, or the new members alone when the voters
    /// stay. Returns the entry's index. [`Core::settle`] goes on with it
    /// once it commits.
    ///
    /// Make a replica a voter once it caught up as a learner. One whose disk
    /// held nothing when it started counts for nothing until enough of the
    /// voters answered: if a majority of the new voters are such, the change
    /// never commits.
    ///
    /// # Errors
    ///
    /// [`ChangeError`] if the change would leave no voter, if it does not
    /// lead, if its last change or an entry of its term is not committed
    /// yet, or if the change would change nothing.
    pub fn change(
        &mut self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
    ) -> Result<(Index, Step), ChangeError> {
        if voters.is_empty() {
            return Err(ChangeError::NoVoters);
        }
        self.leads()?;
        if !self.settled() || self.members.is_joint() {
            return Err(ChangeError::Unsettled);
        }
        let next = self.members.towards(voters, learners);
        if next == self.members {
            return Err(ChangeError::Unchanged);
        }
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        let at = self.append([Payload::Change(next)], &mut step);
        self.replicate_all(Prompt::Growth, &mut step);
        self.advance();
        Ok((at, step.close(before, self.hard, self.commit)))
    }

    /// As the leader, goes on with a change of members once its last one
    /// commits: after a joint entry, appends the new voters alone; after
    /// that, steps down if it is none of them. Does nothing otherwise.
    pub fn settle(&mut self) -> Step {
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        if self.settled() {
            if self.members.is_joint() {
                let left = self.members.left();
                let _at = self.append([Payload::Change(left)], &mut step);
                self.replicate_all(Prompt::Growth, &mut step);
                self.advance();
            } else if !self.members.keeps(self.me()) {
                self.role = Role::follower(None, Wait::Over);
                self.wait();
            }
        }
        step.close(before, self.hard, self.commit)
    }

    /// Asks each of `members` whether they still name it: the leader among
    /// them answers if they do not, and lets it drop its log. Does nothing
    /// while it leads or holds no log.
    pub fn inquire(&self, members: impl IntoIterator<Item = NodeId>) -> Step {
        let mut step = Step::default();
        if matches!(self.role, Role::Leader { .. }) || self.log.last_index() == Index::ZERO {
            return step;
        }
        for member in members {
            if member != self.config.me() {
                step.send(
                    member,
                    Message::Inquiry {
                        term: self.hard.term(),
                        incarnation: self.hard.incarnation(),
                    },
                );
            }
        }
        step
    }

    /// As the leader, tells `from` that it may drop its log, if the
    /// committed members leave it out. From now on it reads no
    /// acknowledgement of the incarnation `from` is in, should it join
    /// again.
    fn inquired(&mut self, from: NodeId, incarnation: Incarnation, step: &mut Step) {
        if !self.settled() || self.members.includes(from) {
            return;
        }
        let Role::Leader { dismissed, .. } = &mut self.role else {
            return;
        };
        let left = self.changed;
        let named = dismissed.entry(from).or_default();
        *named = (*named).max(incarnation.next());
        step.send(
            from,
            Message::Dismiss {
                term: self.hard.term(),
                incarnation: *named,
                left,
            },
        );
    }

    /// Drops its log, which the leader of `term` says the members left
    /// out, and starts `incarnation`. An answer to an incarnation before
    /// its own, or of a leader before the latest it heard of, may come
    /// after it joined again: it drops nothing then.
    fn dismissed(&mut self, term: Term, incarnation: Incarnation, left: Index) -> Option<Snapshot> {
        if term != self.hard.term() || incarnation <= self.hard.incarnation() {
            return None;
        }
        Some(self.drop_log(self.log.last(), self.hard.renamed(incarnation), left))
    }

    /// Drops its log, which ended at `last`, over the change at `left`, and
    /// starts `incarnation`.
    fn drop_log(&mut self, last: Position, incarnation: Incarnation, left: Index) -> Snapshot {
        self.hard = self.hard.gave_up(last).left_at(left);
        self.hard = self.hard.incarnated(incarnation);
        let wait = match self.role {
            Role::Follower { wait, .. } => wait,
            Role::PreCandidate { .. } | Role::Candidate { .. } | Role::Leader { .. } => Wait::Over,
        };
        self.role = Role::follower(None, wait);
        self.commit = Index::ZERO;
        // It keeps its records: it lost nothing, and says so with its votes.
        self.healing = None;
        self.log.reset(Base::default());
        self.disk.reset(Index::ZERO);
        self.rebase();
        Snapshot::Dropped
    }

    /// The change that left it out before the last one that brought it back,
    /// if its log names both and it did not drop a log over that yet.
    fn returned(&self) -> Option<Index> {
        let absences = self.log.absences(self.config.me(), self.changed);
        Some(absences.back()).filter(|left| *left > self.hard.left())
    }

    /// As the leader, hands its lead to the voter `to`: it takes no write
    /// and answers no read from now on, and once `to`'s log holds all of
    /// its own, tells `to` to stand in the next term at once and steps
    /// down. Unless `to` catches up within the longest patience, it goes
    /// on leading.
    ///
    /// # Errors
    ///
    /// [`HandError`] if it does not lead, hands its lead over already, if
    /// `to` is itself or no voter, or if its last change or an entry of
    /// its term is not committed yet.
    pub fn hand_over(&mut self, to: NodeId) -> Result<Step, HandError> {
        self.leads()?;
        if to == self.config.me() || !self.members.votes(to) {
            return Err(HandError::NoVoter(to));
        }
        if !self.settled() || self.members.is_joint() {
            return Err(HandError::Unsettled);
        }
        let before = (self.hard, self.commit);
        let mut step = Step::default();
        let until = self.now.after(self.config.patience().most());
        if let Role::Leader { handing, .. } = &mut self.role {
            *handing = Some(Handing::new(to, until));
        }
        self.replicate(to, Prompt::Growth, &mut step);
        self.hand(&mut step);
        Ok(step.close(before, self.hard, self.commit))
    }

    /// As a leader that hands its lead over, steps down and tells the
    /// voter it hands it to, once the voter's log holds all of its own.
    fn hand(&mut self, step: &mut Step) {
        let last = self.log.last_index();
        let Role::Leader {
            peers,
            handing: Some(handing),
            ..
        } = &self.role
        else {
            return;
        };
        let to = handing.to();
        if peers.matched(to) < last {
            return;
        }
        step.send(
            to,
            Message::Handover {
                term: self.hard.term(),
            },
        );
        self.role = Role::follower(None, Wait::Over);
        self.wait();
    }

    /// Stands at once, if `from` leads its term and handed it the lead.
    fn handed(&mut self, from: NodeId, term: Term, step: &mut Step) {
        let follows = matches!(
            self.role,
            Role::Follower { leader: Some(leader), .. } if leader == from
        );
        if term == self.hard.term()
            && follows
            && self.eligible()
            && self.hard.recall() == Recall::Whole
        {
            self.stand(Plea::Handed, step);
        }
    }

    /// As the leader, how far the machine must have applied the log to
    /// answer a read: no other leader can have committed anything since,
    /// for a quorum echoed a stamp of its own term recently enough that
    /// none of them votes yet (a lease), and it has committed an entry of
    /// its own term, so it knows every entry committed before.
    ///
    /// # Errors
    ///
    /// [`ReadError::NotLeader`] when it does not lead, and
    /// [`ReadError::Unsure`] when it holds no lease or has committed no
    /// entry of its term. While it counts itself for nothing it holds none:
    /// it may have voted for another.
    pub fn read(&self) -> Result<Index, ReadError> {
        self.leads()?;
        let own = self.log.term_at(self.commit) == Some(self.hard.term());
        let taken = match self.role {
            Role::Leader { taken, .. } => taken,
            Role::Follower { .. } | Role::PreCandidate { .. } | Role::Candidate { .. } => {
                Index::ZERO
            }
        };
        let counts = self.hard.recall().voice() == Voice::Counts;
        if own && counts && taken <= self.commit && self.heard_within(self.config.lease()) {
            Ok(self.commit)
        } else {
            Err(ReadError::Unsure)
        }
    }

    /// As the leader, whether a quorum echoed stamps less than `millis`
    /// old (its own counts as now).
    fn heard_within(&self, millis: u64) -> bool {
        let Some(peers) = self.role.peers() else {
            return false;
        };
        let now = self.now;
        let mut fresh = peers.echoed(|stamp| stamp.after(millis) > now);
        let _me = fresh.insert(self.config.me());
        self.members.quorum(&fresh)
    }

    /// `Ok` if it leads its term.
    fn leads(&self) -> Result<(), NotLeader> {
        match self.role {
            Role::Leader { handing: None, .. } => Ok(()),
            Role::Leader {
                handing: Some(handing),
                ..
            } => Err(NotLeader::Handing(handing.to())),
            Role::Follower { .. } | Role::PreCandidate { .. } | Role::Candidate { .. } => {
                Err(self.leader().map_or(NotLeader::Unknown, NotLeader::Follows))
            }
        }
    }

    /// Whether, as the leader, it has committed its last change and an
    /// entry of its own term.
    fn settled(&self) -> bool {
        matches!(self.role, Role::Leader { handing: None, .. })
            && self.changed <= self.commit
            && self.log.term_at(self.commit) == Some(self.hard.term())
    }

    /// Whether it may stand for election: it votes under its log's last
    /// change, or that change may not be committed and it voted under the
    /// one before. Without the second, a replica that holds a change that
    /// leaves it out, and that no voter of the change holds, could keep
    /// every leader out: it would not stand, and it would refuse its vote
    /// to every voter, whose logs are behind its own. One that dropped its
    /// log does not stand before it holds as much again: its own vote
    /// would stand for entries it lacks.
    fn eligible(&self) -> bool {
        let me = self.config.me();
        let votes = self.members.votes(me)
            || (self.changed > self.commit
                && self
                    .log
                    .last_change(self.changed.prev())
                    .is_some_and(|(_, m)| m.votes(me)));
        votes && self.log.last().covers(self.hard.ended())
    }

    /// Whether a log that ends at `last` is at least as up to date as its
    /// own, and as the one it dropped.
    fn reached(&self, last: Position) -> bool {
        last.covers(self.log.last()) && last.covers(self.hard.ended())
    }

    /// Takes the members of the log's last change, once the log is a
    /// snapshot and the entries after it.
    fn rebase(&mut self) {
        let start = self.log.start();
        (self.changed, self.members) = self.log.members_at(start);
        self.recount(start);
        self.track();
    }

    /// Takes the members of the log's last change, once the log kept its
    /// first `keep` entries and took new ones after them.
    fn recount(&mut self, keep: Index) {
        if self.changed > keep {
            (self.changed, self.members) = self.log.members_at(keep);
        }
        let before = self.changed;
        let mut at = keep.max(self.log.start());
        for entry in self.log.after(keep) {
            at = at.next().unwrap_or(at);
            if let Payload::Change(members) = entry.payload() {
                self.changed = at;
                self.members = members.clone();
            }
        }
        if self.changed != before {
            self.track();
        }
    }

    /// As the leader, keeps track of every member but itself, and only
    /// of them: one that joins is sent the log from its last entry on, and
    /// answers in the incarnation it was dismissed into, if it was.
    fn track(&mut self) {
        let me = self.config.me();
        let next = self.log.last_index().max(Index::new(1));
        if let Role::Leader {
            peers, dismissed, ..
        } = &mut self.role
        {
            peers.track(me, &self.members, (next, self.now), dismissed);
        }
    }

    // ------------------------------------------------------------------
    // Time
    // ------------------------------------------------------------------

    fn tick(&mut self, now: Time, step: &mut Step) {
        self.now = self.now.max(now);
        if self.leader().is_some() {
            self.led = self.now;
        }
        if self.now < self.deadline {
            return;
        }
        self.give_up();
        if let Role::Leader { since, handing, .. } = &mut self.role {
            // A voter that did not catch up in time is given up on: the
            // leader goes on leading.
            if handing.is_some_and(|handing| handing.over(self.now)) {
                *handing = None;
            }
            let since = *since;
            // A leader no quorum heard from for as long as a follower may
            // wait steps down: the others may have elected another.
            let max = self.config.patience().most();
            if self.now >= since.after(max) && !self.heard_within(max) {
                self.role = Role::follower(None, Wait::Over);
                self.wait();
                return;
            }
            self.replicate_all(Prompt::Heartbeat, step);
            self.deadline = self.now.after(self.config.heartbeat());
        } else if self.eligible() {
            self.ask(step);
        } else {
            // It may not stand: it only stops waiting, and has nothing
            // more to echo.
            if let Role::Follower {
                leader,
                wait,
                stamp,
                ..
            } = &mut self.role
            {
                *leader = None;
                *wait = Wait::Over;
                *stamp = None;
            }
            self.wait();
        }
    }

    /// How long until it next does something by itself, or a pulse if that
    /// is sooner. A driver that tells it the time then, and not only every
    /// pulse, keeps the waits of the replicas as far apart as they drew
    /// them.
    pub(crate) fn pause(&self) -> std::time::Duration {
        let left = self
            .deadline
            .as_millis()
            .saturating_sub(self.now.as_millis());
        std::time::Duration::from_millis(left.max(1)).min(self.config.pulse())
    }

    /// Sets the deadline to a fresh draw of the patience.
    fn wait(&mut self) {
        let patience = self.waits.draw(self.config.patience());
        self.deadline = self.now.after(patience);
    }

    // ------------------------------------------------------------------
    // Elections
    // ------------------------------------------------------------------

    /// Asks the voters whether they would vote for it in the next term,
    /// which it stands in once a quorum would.
    fn ask(&mut self, step: &mut Step) {
        let Some(ask) = self.question() else {
            return;
        };
        let me = self.config.me();
        self.role = Role::PreCandidate {
            poll: Poll::asked(me, self.hard.recall()),
        };
        self.wait();
        for voter in self.members.voters().filter(|voter| *voter != me) {
            step.send(voter, Message::PreVote(ask));
        }
        self.count_pre(step);
    }

    /// What it asks as a pre-candidate, unless no term is left.
    fn question(&self) -> Option<Ask> {
        let term = self.hard.term().next()?;
        let own = self.hard.incarnation();
        Some(Ask::new(term, self.log.last(), self.plea(), own))
    }

    /// What it asks a quorum for.
    fn plea(&self) -> Plea {
        if self.hard.recall() == Recall::Founding {
            Plea::Found(None)
        } else {
            Plea::Vote
        }
    }

    /// Stands once a quorum would vote for it, unless it forgot; or, for
    /// a revival, once every voter would or forgot.
    fn count_pre(&mut self, step: &mut Step) {
        let Role::PreCandidate { poll } = &self.role else {
            return;
        };
        if self.hard.recall().stands() && poll.carries(&self.members) {
            self.stand(self.plea(), step);
        } else if poll.revives(&self.members) {
            self.stand(Plea::Revive(None), step);
        }
    }

    /// Answers a pre-candidate, and changes nothing: it would vote for it
    /// in `term` unless it waits for a leader or leads, its term is `term`
    /// or later, its log is more up to date, or it forgot. A refusal
    /// carries its own term, which a pre-candidate behind it takes; a
    /// replica that forgot, or whose disk lost something, says so, in
    /// `term`, if its log is no more up to date.
    fn pre_vote(&self, from: NodeId, ask: Ask, step: &mut Step) {
        let behind = self.reached(ask.last()) && ask.term() > self.hard.term();
        let recall = self.hard.recall();
        let (term, verdict) = if behind && self.free() && self.hard.would(ask.plea()) {
            // An empty one that would vote for a founder is new.
            (ask.term(), Verdict::Granted(message::Disk::Kept))
        } else if behind && !recall.stands() {
            (ask.term(), Verdict::Forgot(recall.disk()))
        } else {
            (self.hard.term(), Verdict::Refused)
        };
        let answer = Message::PreVoted {
            term,
            verdict,
            incarnation: self.hard.incarnation(),
            asked: ask.incarnation(),
        };
        step.send(from, answer);
        // One that asks has stopped waiting for its leader. It refused
        // before if it was asked, and it cannot win with less in its log:
        // asked again now, it grants.
        if let Role::PreCandidate { .. } = self.role
            && !self.reached(ask.last())
            && let Some(own) = self.question()
        {
            step.send(from, Message::PreVote(own));
        }
    }

    /// Whether it may vote: it neither leads nor waits for a leader.
    const fn free(&self) -> bool {
        match self.role {
            Role::Follower { wait, .. } => matches!(wait, Wait::Over),
            Role::PreCandidate { .. } | Role::Candidate { .. } => true,
            Role::Leader { .. } => false,
        }
    }

    /// Counts a grant of its pre-vote for `term`, or a voter that forgot,
    /// or takes the later term of a refusal: asking again in a term the
    /// voter has seen would never win it.
    fn pre_voted(
        &mut self,
        from: NodeId,
        (term, verdict, incarnation): (Term, Verdict, Incarnation),
        step: &mut Step,
    ) {
        if verdict == Verdict::Refused {
            self.observe(term);
            return;
        }
        if Some(term) != self.hard.term().next() {
            return;
        }
        if let Role::PreCandidate { poll } = &mut self.role {
            poll.hear(from, verdict, incarnation);
            self.count_pre(step);
        }
    }

    /// Stands for election in the next term, for a revival or not.
    fn stand(&mut self, plea: Plea, step: &mut Step) {
        let Some(term) = self.hard.term().next() else {
            return;
        };
        let me = self.config.me();
        let own = self.hard.incarnation();
        self.hard = self.hard.voted(term, Some(Ballot::new(me, own)));
        let mut gathered = Gathered::default();
        gathered.take((me, self.hard.recall().disk()), self.pool.testimony());
        let asked = match &self.role {
            Role::PreCandidate { poll } => poll.clone(),
            Role::Follower { .. } | Role::Candidate { .. } | Role::Leader { .. } => Poll::default(),
        };
        self.role = Role::Candidate {
            poll: Poll::stood(me, self.hard.recall(), &asked),
            plea,
            gathered,
        };
        self.wait();
        for voter in self.members.voters().filter(|voter| *voter != me) {
            let plea = asked.addressed(plea, voter);
            let ask = Ask::new(term, self.log.last(), plea, own);
            step.send(voter, Message::RequestVote(ask));
        }
        self.count(step);
    }

    /// Becomes the leader once a quorum granted its vote, or every voter
    /// its revival: then it holds every entry a voter does, in memory. That
    /// makes it whole no sooner than its disk holds them too, and if it was
    /// empty, than others vouch for it ([`Self::affirm`]).
    fn count(&mut self, step: &mut Step) {
        let Role::Candidate { poll, plea, .. } = &self.role else {
            return;
        };
        match plea {
            Plea::Vote | Plea::Handed | Plea::Found(_) if poll.carries(&self.members) => {}
            Plea::Revive(_) if poll.revives(&self.members) => {}
            Plea::Vote | Plea::Handed | Plea::Found(_) | Plea::Revive(_) => return,
        }
        let first = self.log.last_index().next().unwrap_or_default();
        let role = std::mem::replace(
            &mut self.role,
            Role::Leader {
                peers: Peers::default(),
                since: self.now,
                first,
                taken: first,
                handing: None,
                dismissed: BTreeMap::new(),
            },
        );
        let back = match role {
            Role::Candidate { gathered, .. } => self.take_back(gathered),
            Role::Follower { .. } | Role::PreCandidate { .. } | Role::Leader { .. } => Vec::new(),
        };
        // The blank entry last: once it commits, so did every write done
        // on the fast path before this term, and the witnesses forget
        // their records of earlier terms.
        let taken = self.append(
            back.into_iter()
                .map(Payload::Fast)
                .chain(std::iter::once(Payload::Blank)),
            step,
        );
        if let Role::Leader { taken: end, .. } = &mut self.role {
            *end = taken;
        }
        self.healing = None;
        if self.hard.recall().voice() == Voice::Counts {
            self.heal(Some(taken));
        }
        self.track();
        self.replicate_all(Prompt::Growth, step);
        self.deadline = self.now.after(self.config.heartbeat());
        self.advance();
    }

    /// Takes the term of a message: a later term makes it a follower of a
    /// leader it does not know yet, with no vote cast.
    /// A follower that waits for its leader goes on waiting: it may have
    /// told its leader it holds entries, which the leader's lease rests on.
    fn observe(&mut self, term: Term) {
        if term > self.hard.term() {
            self.hard = self.hard.voted(term, None);
            let wait = match self.role {
                Role::Follower { wait, .. } => wait,
                Role::PreCandidate { .. } | Role::Candidate { .. } | Role::Leader { .. } => {
                    self.wait();
                    Wait::Over
                }
            };
            self.role = Role::follower(None, wait);
        }
    }

    /// A replica that forgot grants only a revival, and an empty one the
    /// vote of a replica that founds the shard, too: it is whole then, as it
    /// was new.
    fn request_vote(&mut self, from: NodeId, ask: Ask, step: &mut Step) {
        let granted = self.hard.grants(from, &ask);
        let (verdict, testimony) = if let Some(hard) = granted.filter(|_| self.reached(ask.last()))
        {
            self.hard = hard;
            if matches!(ask.plea(), Plea::Found(_)) {
                self.recalls(Recall::Whole);
            }
            self.wait();
            let disk = self.hard.recall().disk();
            (Verdict::Granted(disk), self.pool.testimony())
        } else {
            (Verdict::Refused, Vec::new())
        };
        let answer = Message::Vote {
            term: self.hard.term(),
            verdict,
            asked: ask.incarnation(),
            testimony,
        };
        step.send(from, answer);
    }

    fn vote(
        &mut self,
        from: NodeId,
        (term, verdict, testimony): (Term, Verdict, Vec<Testimony>),
        step: &mut Step,
    ) {
        if term != self.hard.term() {
            return;
        }
        let Verdict::Granted(disk) = verdict else {
            self.refused(from, verdict);
            return;
        };
        if let Role::Candidate { poll, gathered, .. } = &mut self.role {
            poll.take(from, verdict);
            gathered.take((from, disk), testimony);
            self.count(step);
        }
    }

    /// Counts a voter that refused its vote. Once no quorum is left that may
    /// elect it, among those that answered, it asks for the next term soon, and
    /// not only as long after as a follower waits: if nobody won this one, the
    /// shard has no leader. A vote that comes until then still counts. The draw
    /// keeps those that split the votes from doing so again, and leaves a
    /// winner the time to be heard from.
    fn refused(&mut self, from: NodeId, verdict: Verdict) {
        let Role::Candidate { poll, .. } = &mut self.role else {
            return;
        };
        poll.take(from, verdict);
        if poll.failed(&self.members) {
            let soon = self.waits.draw(self.config.again());
            self.deadline = self.deadline.min(self.now.after(soon));
        }
    }

    // ------------------------------------------------------------------
    // Replication
    // ------------------------------------------------------------------

    /// Takes a message, and returns the snapshot it put in place of its
    /// log, if it did.
    fn receive(&mut self, from: NodeId, message: Message, step: &mut Step) -> Option<Snapshot> {
        match message {
            // A pre-vote's term is one nobody started; a refusal's term is
            // the voter's own.
            Message::PreVote(ask) => self.pre_vote(from, ask, step),
            // What it asked for before its disk lost something counts for
            // nothing.
            Message::PreVoted { asked, verdict, .. }
                if asked != self.hard.incarnation() && verdict != Verdict::Refused => {}
            Message::PreVoted {
                term,
                verdict,
                incarnation,
                ..
            } => self.pre_voted(from, (term, verdict, incarnation), step),
            // A follower that waits for its leader reads no request for
            // votes, but for a revival when it forgot, or for the replica
            // its leader handed its lead to: no voter holds a lease then.
            Message::RequestVote(ask)
                if matches!(
                    self.role,
                    Role::Follower {
                        wait: Wait::Waiting,
                        ..
                    }
                ) && ask.plea() != Plea::Handed
                    && (!matches!(ask.plea(), Plea::Revive(_)) || self.hard.recall().stands()) => {}
            Message::Handover { term } => self.handed(from, term, step),
            // Its term says nothing: a replica left out deposes nobody.
            Message::Inquiry { incarnation, .. } => self.inquired(from, incarnation, step),
            message @ (Message::RequestVote(_)
            | Message::Vote { .. }
            | Message::Append(_)
            | Message::Ack { .. }
            | Message::Unheard { .. }
            | Message::Snapshot { .. }
            | Message::Dismiss { .. }) => {
                self.observe(message.term());
                return self.heed(from, message, step);
            }
        }
        None
    }

    /// Takes a message whose term it observed.
    fn heed(&mut self, from: NodeId, message: Message, step: &mut Step) -> Option<Snapshot> {
        match message {
            Message::RequestVote(ask) => self.request_vote(from, ask, step),
            Message::Vote { asked, .. } if asked != self.hard.incarnation() => {}
            Message::Vote {
                term,
                verdict,
                testimony,
                ..
            } => self.vote(from, (term, verdict, testimony), step),
            Message::Append(append) => return self.take(from, append, step),
            Message::Ack {
                term,
                answer,
                stamp,
                incarnation,
                voice,
            } => {
                let ack = Ack::new(answer, stamp, (incarnation, voice));
                self.acked(from, (term, ack), step);
            }
            Message::Unheard { term, writes } => self.drop_unheard(term, writes, step),
            Message::Snapshot { term, base } => return self.install(from, term, base, step),
            Message::Dismiss {
                term,
                incarnation,
                left,
            } => return self.dismissed(term, incarnation, left),
            Message::PreVote(_)
            | Message::PreVoted { .. }
            | Message::Handover { .. }
            | Message::Inquiry { .. } => {}
        }
        None
    }

    /// Appends `payloads` in its own term, in memory, and asks the driver
    /// to write them in one write. Returns where the log ends.
    fn append<I>(&mut self, payloads: I, step: &mut Step) -> Index
    where
        I: IntoIterator<Item = Payload>,
    {
        let keep = self.log.last_index();
        let term = self.hard.term();
        let entries: Vec<Entry> = payloads
            .into_iter()
            .map(|payload| Entry::new(term, payload))
            .collect();
        if entries.is_empty() {
            return keep;
        }
        for entry in &entries {
            let _index = self.log.push(entry.clone());
        }
        self.recount(keep);
        let end = self.log.last_index();
        let id = self.disk.write(keep, &entries);
        step.write(Write::new(id, keep, entries));
        end
    }

    /// As the leader, sends every follower what it lacks, or a heartbeat.
    fn replicate_all(&mut self, prompt: Prompt, step: &mut Step) {
        let Some(peers) = self.role.peers() else {
            return;
        };
        for peer in peers.ids() {
            self.replicate(peer, prompt, step);
        }
    }

    /// As the leader, sends `peer` what it lacks, as far as there is room, or
    /// a heartbeat. It sends nothing while it founds the shard.
    fn replicate(&mut self, peer: NodeId, prompt: Prompt, step: &mut Step) {
        if self.hard.recall() == Recall::Founding {
            return;
        }
        let own = (self.config.me(), self.counted());
        let term = self.hard.term();
        let Role::Leader { peers, .. } = &mut self.role else {
            return;
        };
        let incarnation = peers.addressed(own, &self.members, peer);
        let to = (incarnation, self.config.flow());
        let logs = (&self.log, &self.arrears);
        let sending = Sending::new(logs, (term, self.now), self.commit, to);
        sending.send(peers, peer, prompt, step);
    }

    /// Hears from `from`, which leads `term`, or led an earlier one. A
    /// replica that follows it from now on, if it may, returns `Followed`.
    /// A stamp, if the message has one, is the leader's clock when it
    /// sent it, which the follower echoes from now on.
    fn follow(&mut self, from: NodeId, term: Term, stamp: Option<Time>, step: &mut Step) -> Heard {
        if term < self.hard.term() {
            step.send(
                from,
                Message::Ack {
                    term: self.hard.term(),
                    answer: Answer::Lacks(self.log.last_index()),
                    stamp: None,
                    incarnation: self.hard.incarnation(),
                    voice: self.hard.recall().voice(),
                },
            );
            return Heard::Stale;
        }
        match &self.role {
            Role::Leader { .. } => return Heard::Stale,
            Role::PreCandidate { .. } | Role::Candidate { .. } => {
                self.role = Role::follower(Some(from), Wait::Waiting);
            }
            Role::Follower { .. } => {}
        }
        if let Role::Follower {
            leader,
            wait,
            stamp: echoed,
            ..
        } = &mut self.role
        {
            let _known = leader.get_or_insert(from);
            *wait = Wait::Waiting;
            *echoed = (*echoed).max(stamp);
        }
        self.recalls(self.hard.recall().following());
        self.wait();
        Heard::Followed
    }

    /// As a follower, answers `from` that it does not hold what an append
    /// stamped `stamp` brought.
    fn answer(&self, from: NodeId, answer: Answer, stamp: Time, step: &mut Step) {
        let ack = Message::Ack {
            term: self.hard.term(),
            answer,
            stamp: Some(stamp),
            incarnation: self.hard.incarnation(),
            voice: self.hard.recall().voice(),
        };
        step.send(from, ack);
    }

    /// As a follower, takes entries from the leader of its term. Entries
    /// that bring it back after it was left out it takes none of: it drops
    /// its log. One that differs from what it knows is committed is a late
    /// one, of a leader that lacks that and which a later leader followed:
    /// it takes and answers nothing.
    fn take(&mut self, from: NodeId, append: Append, step: &mut Step) -> Option<Snapshot> {
        let term = append.term();
        if self.follow(from, term, Some(append.stamp()), step) == Heard::Stale {
            return None;
        }
        let append = match self.staged.arrive(append, &self.log) {
            Arrival::Taken(append) => append,
            Arrival::Awaits(answer, stamp) => {
                self.answer(from, answer, stamp, step);
                return None;
            }
        };
        let prev = append.prev();
        let entries = append.entries();
        if self.log.contradicts(prev.index(), entries, self.commit) {
            return None;
        }
        // The leader sent this once it heard from this incarnation, or
        // named a later one as it dismissed this replica, which never
        // heard: it answers in that one from now on.
        let own = self.hard.incarnation();
        let known = append.incarnation() == Some(own);
        if let Some(named) = append.incarnation() {
            self.hard = self.hard.incarnated(self.hard.renamed(named));
        }
        if !self.log.holds(prev) {
            let hint = self.log.last_index().min(prev.index().prev());
            self.answer(from, Answer::Lacks(hint), append.stamp(), step);
            return None;
        }
        let held = self.log.last();
        if let Merged::Took { keep } = self.log.merge(prev.index(), entries) {
            self.recount(keep);
            self.healing = self.healing.filter(|upto| *upto <= keep);
            let taken = self.log.after(keep).to_vec();
            // Before anything of it is on disk or acknowledged: the leader
            // counts on nothing that goes.
            let changed = |entry: &Entry| matches!(entry.payload(), Payload::Change(_));
            if taken.iter().any(changed)
                && let Some(left) = self.returned()
            {
                let incarnation = own.unnamed().max(self.hard.incarnation());
                return Some(self.drop_log(held, incarnation, left));
            }
            let id = self.disk.write(keep, &taken);
            step.write(Write::new(id, keep, taken));
        }
        let last = append.last();
        let Role::Follower { verified, .. } = &mut self.role else {
            return None;
        };
        // Before its log's start it cannot tell whether the entries are its
        // own, unless the leader appended the last of them.
        let tells = last >= self.log.start() || append.last_term() == term;
        if tells {
            *verified = (*verified).max(last);
        }
        // The end of the log of a leader that heard from this incarnation:
        // it holds every entry the leader counted this replica for.
        let ends = append.reach() == Reach::End;
        self.heal((known && ends).then_some(last));
        self.commit_to(append.commit().min(last));
        self.log.spread(append.everywhere());
        self.tell_unheard(from, term, step);
        if !tells {
            // It learnt nothing of what it holds, but the leader is to go on
            // to where its log starts.
            self.answer(from, Answer::Took(last), append.stamp(), step);
            return None;
        }
        let prompt = if entries.is_empty() {
            Prompt::Heartbeat
        } else {
            Prompt::Growth
        };
        self.acknowledge(prompt, step);
        None
    }

    /// As a follower, takes the snapshot `base` from the leader of its
    /// term, unless it knows as much committed already. If its disk holds
    /// the snapshot's last entry, it learns only that it is committed and
    /// keeps its entries, those after it with them: a stale snapshot cuts
    /// nothing a later message appended. Otherwise the snapshot takes the
    /// place of its log, on disk before it answers: it returns it.
    fn install(
        &mut self,
        from: NodeId,
        term: Term,
        base: Base,
        step: &mut Step,
    ) -> Option<Snapshot> {
        if self.follow(from, term, None, step) == Heard::Stale {
            return None;
        }
        let last = base.last();
        let mut received = None;
        if last.index() > self.commit {
            if !self.log.holds(last) || self.held() < last.index() {
                self.healing = None;
                self.hard = self.hard.gave_up(self.log.last());
                self.log.reset(base.clone());
                self.disk.reset(last.index());
                self.rebase();
                received = Some(Snapshot::Received(base));
            }
            self.commit = last.index();
        }
        if let Role::Follower { verified, .. } = &mut self.role {
            *verified = (*verified).max(last.index());
        }
        self.acknowledge(Prompt::Heartbeat, step);
        received
    }

    /// As a follower, tells its leader how much of the leader's log it
    /// holds, if that grew or the leader sent a heartbeat. While it has no
    /// [room](Config::within) for more, it tells of no more than before.
    fn acknowledge(&mut self, prompt: Prompt, step: &mut Step) {
        let held = self.held();
        let (term, incarnation) = (self.hard.term(), self.hard.incarnation());
        let voice = self.hard.recall().voice();
        let Role::Follower {
            leader: Some(leader),
            verified,
            acked,
            stamp,
            ..
        } = &mut self.role
        else {
            return;
        };
        let holds = (*verified).min(held);
        // Its leader sends more only as it learns that what it sent came. What
        // is committed needs this replica for no quorum.
        let full = self.log.grew() >= self.config.room();
        let holds = if full && holds <= self.commit {
            holds.min(*acked)
        } else {
            holds
        };
        if holds > *acked || prompt == Prompt::Heartbeat {
            *acked = holds;
            step.send(
                *leader,
                Message::Ack {
                    term,
                    answer: Answer::Holds(holds),
                    stamp: *stamp,
                    incarnation,
                    voice,
                },
            );
        }
    }

    fn synced(&mut self, id: WriteId, step: &mut Step) {
        self.disk.synced(id);
        self.tighten();
        self.heal(None);
        match self.role {
            Role::Follower { .. } => self.acknowledge(Prompt::Growth, step),
            Role::Leader { .. } => {
                self.founds(step);
                self.advance();
            }
            Role::PreCandidate { .. } | Role::Candidate { .. } => {}
        }
    }

    /// Recalls as `recall` says from now on.
    fn recalls(&mut self, recall: Recall) {
        if recall != self.hard.recall() {
            self.hard = self.hard.kept(self.hard.keeping(), recall);
        }
    }

    /// Is whole again once it holds what it may have lost: the log of a
    /// leader that heard from its incarnation, `known` to end there if the
    /// leader just told. Its disk has to hold it, unless it only forgot,
    /// and counts its memory.
    fn heal(&mut self, known: Option<Index>) {
        let recall = self.hard.recall();
        if recall == Recall::Whole {
            return;
        }
        self.healing = self.healing.or(known);
        let Some(upto) = self.healing else {
            return;
        };
        let holds = if recall == Recall::Forgetful {
            self.held()
        } else {
            self.disk.durable()
        };
        if holds < upto {
            return;
        }
        self.healing = None;
        if recall != Recall::Forgetful {
            self.hard = self.hard.renewed_at(upto);
        }
        self.recalls(Recall::Whole);
        // What it told so far may have counted for nothing.
        if let Role::Follower { acked, .. } = &mut self.role {
            *acked = Index::ZERO;
        }
    }

    /// As a leader that was empty, is whole as any that was: once others
    /// vouch for it, by an entry of its own, and its disk holds that. Before,
    /// it may have voted for a candidate of a later term, and lost that vote.
    fn affirm(&mut self) {
        let Role::Leader { peers, first, .. } = &self.role else {
            return;
        };
        let empty = matches!(self.hard.recall(), Recall::Empty | Recall::Lost);
        let me = self.config.me();
        let first = *first;
        if empty && peers.vouch((me, Index::ZERO), &self.members, (me, first)) {
            self.heal(Some(first));
        }
    }

    /// As the leader that founds the shard, is whole once its disk holds the
    /// first entry of its term, and sends its log from then on.
    fn founds(&mut self, step: &mut Step) {
        let own = self.log.term_at(self.disk.durable()) == Some(self.hard.term());
        if self.hard.recall() == Recall::Founding && own {
            self.recalls(Recall::Whole);
            self.replicate_all(Prompt::Growth, step);
        }
    }

    fn acked(&mut self, from: NodeId, (term, ack): (Term, Ack), step: &mut Step) {
        if term != self.hard.term() {
            return;
        }
        let Role::Leader { peers, .. } = &mut self.role else {
            return;
        };
        let last = self.log.last_index();
        let (told, emptied) = peers.hear(from, &ack, (last.next().unwrap_or(last), self.now));
        let behind = peers.next(from).is_some_and(|next| next <= last);
        if emptied == Emptied::Now {
            let _vouching = self.append([Payload::Blank], step);
            self.replicate_all(Prompt::Growth, step);
        }
        self.affirm();
        match told {
            Told::Nothing => {}
            Told::Holds => {
                self.advance();
                self.hand(step);
                if behind {
                    self.replicate(from, Prompt::Growth, step);
                }
            }
            Told::Took if !behind => {}
            Told::Took | Told::Lacks => self.replicate(from, Prompt::Growth, step),
        }
    }

    /// As the leader, commits as far as a quorum holds its log, up to an
    /// entry of its own term, and learns how far every member does.
    fn advance(&mut self) {
        let held = self.counted();
        let Some(peers) = self.role.peers() else {
            return;
        };
        let everywhere = peers.held().map(|(_, matched)| matched);
        self.log.spread(everywhere.fold(held, Index::min));
        let me = self.config.me();
        let quorum = self.members.agreed(|node| {
            if node == me {
                held
            } else {
                peers.matched(node)
            }
        });
        if self.log.term_at(quorum) == Some(self.hard.term()) {
            self.commit_to(quorum);
        }
    }
}
