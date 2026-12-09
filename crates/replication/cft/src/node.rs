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
//!
//! The core never waits for the disk, except for a new term or vote, which
//! must be durable before any message that rests on it leaves. So the
//! leader's sync runs beside its followers' syncs.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use oleaph_consensus::NodeId;

use crate::core::{
    ChangeError, Config, Core, Event, Hard, NotLeader, Proposed, Step, Time, Write, WriteId,
};
use crate::journal::{Journal, JournalError, Record, Recovered};
use crate::log::{Base, Entry, Payload};
use crate::message::Message;
use crate::position::{Index, Term};

/// Carries messages to the other replicas of the shard.
///
/// A replica calls its link while it holds its core, so a link hands
/// messages on (to a socket, a queue) and never into another replica's
/// [`Handle`] on the same thread: two replicas sending to each other would
/// each wait for the other's core.
pub trait Link: Send + 'static {
    /// Queues `message` for `to`.
    fn send(&mut self, to: NodeId, message: &Message);

    /// Sends everything queued. Called before the core's lock is let go.
    fn flush(&mut self);
}

/// The state machine the committed commands go to, in log order.
pub trait Machine: Send + 'static {
    /// Applies the command committed at `index`.
    fn apply(&mut self, index: Index, command: &[u8]);
}

/// What became of a proposed command or change of members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// It committed at this index, and the machine applied it.
    Committed(Index),
    /// Another leader's entry committed where it was: it will never
    /// commit.
    Lost,
    /// This replica does not lead its term.
    Refused(NotLeader),
    /// The leader made no change of members.
    Declined(ChangeError),
    /// This replica stopped leading, left out of the members, before it
    /// learned what became of it: it may commit or not.
    Unknown,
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
}

/// A command's place in line for its [`Outcome`].
#[derive(Debug)]
pub struct Ticket(Receiver<Outcome>);

impl Ticket {
    /// Waits for the outcome. `None` when the replica stopped first.
    #[must_use]
    pub fn wait(self) -> Option<Outcome> {
        self.0.recv().ok()
    }
}

type Answer = Sender<Outcome>;

/// Hands proposals and messages to a running replica. Cheap to clone.
#[derive(Clone)]
pub struct Handle(Arc<dyn Inbox>);

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handle")
    }
}

impl Handle {
    /// Proposes `command`. The ticket tells what became of it.
    #[must_use]
    pub fn propose(&self, command: Vec<u8>) -> Ticket {
        let (answer, ticket) = mpsc::channel();
        // A stopped replica drops `answer`, which the ticket reports.
        self.0.propose(command, answer);
        Ticket(ticket)
    }

    /// Changes the members to the voters `voters` and the learners
    /// `learners` (see [`Core::change`]). The ticket answers once the
    /// change's first entry commits; a change of voters then goes on to
    /// the new voters alone by itself.
    #[must_use]
    pub fn change(&self, voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>) -> Ticket {
        let (answer, ticket) = mpsc::channel();
        self.0.change(voters, learners, answer);
        Ticket(ticket)
    }

    /// Hands it a message `from` another replica. A stopped replica drops
    /// it, as the network may. So does every replica a snapshot, which
    /// needs the state it stands for beside it, until a link carries that.
    pub fn deliver(&self, from: NodeId, message: Message) {
        self.0.deliver(from, message);
    }
}

/// What a [`Handle`] reaches, whatever the link and machine.
trait Inbox: Send + Sync {
    fn propose(&self, command: Vec<u8>, answer: Answer);
    fn change(&self, voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>, answer: Answer);
    fn deliver(&self, from: NodeId, message: Message);
    /// Stops taking work and lets the disk's thread go.
    fn close(&self);
    /// The first failure that stopped it, if one did.
    fn failure(&self) -> Option<Stopped>;
}

/// A running replica. Dropping it stops it.
#[derive(Debug)]
pub struct Node {
    handle: Handle,
    threads: Option<Threads>,
}

#[derive(Debug)]
struct Threads {
    disk: JoinHandle<Result<(), JournalError>>,
    ticker: JoinHandle<()>,
    /// Dropping it wakes the ticker to end.
    ring: Sender<()>,
}

impl Node {
    /// Starts the replica of `config` from what `journal` held.
    #[must_use]
    pub fn start<L: Link, M: Machine>(
        config: Config,
        journal: Journal,
        recovered: Recovered,
        link: L,
        machine: M,
    ) -> Self {
        let (jobs, queue) = mpsc::channel();
        let pulse = config.pulse();
        // The machine holds the state of the snapshot's entries.
        let applied = recovered.base.last().index();
        let shared = Arc::new(Shared {
            driver: Mutex::new(Driver {
                core: Core::recover(config, recovered.hard, recovered.base, recovered.entries),
                link,
                machine,
                disk: Disk { jobs: Some(jobs) },
                applied,
                waiting: BTreeMap::new(),
                started: Instant::now(),
            }),
            proposals: Mutex::new(Vec::new()),
            synced: Mutex::new(None),
            stopped: AtomicBool::new(false),
            failure: Mutex::new(None),
        });
        let disk = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || sync(journal, queue, &shared))
        };
        let (ring, bell) = mpsc::channel::<()>();
        let ticker = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || tick(&bell, pulse, &shared))
        };
        Self {
            handle: Handle(shared),
            threads: Some(Threads { disk, ticker, ring }),
        }
    }

    /// A handle to give proposals and messages to.
    #[must_use]
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Stops the replica and waits for its threads.
    ///
    /// # Errors
    ///
    /// Why it had stopped already, if it had.
    pub fn stop(mut self) -> Result<(), Stopped> {
        self.halt()
    }

    fn halt(&mut self) -> Result<(), Stopped> {
        let Some(Threads { disk, ticker, ring }) = self.threads.take() else {
            return Ok(());
        };
        self.handle.0.close();
        drop(ring);
        let ticked = ticker.join().map_err(|_| Stopped::Panicked);
        let synced = disk.join().map_err(|_| Stopped::Panicked);
        if let Some(failure) = self.handle.0.failure() {
            return Err(failure);
        }
        ticked?;
        Ok(synced??)
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // Dropping cannot report; `stop` does.
        let _stopped = self.halt();
    }
}

/// What every thread that works the replica shares.
struct Shared<L, M> {
    driver: Mutex<Driver<L, M>>,
    /// Proposals no thread has handed to the core yet.
    proposals: Mutex<Vec<(Vec<u8>, Answer)>>,
    /// The last write the disk's thread synced that no thread has told
    /// the core of yet. The disk's thread never waits for the core: the
    /// core may be waiting for it, for a new term or vote.
    synced: Mutex<Option<WriteId>>,
    stopped: AtomicBool,
    failure: Mutex<Option<Stopped>>,
}

/// `mutex`'s guard, or `None` once a thread panicked holding it.
fn lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    mutex.lock().ok()
}

impl<L: Link, M: Machine> Shared<L, M> {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Takes no more work. The tickets of the proposals it has report
    /// that it stopped, even after a thread panicked holding them.
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.proposals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.driver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waiting
            .clear();
    }

    fn fail(&self, failure: Stopped) {
        if let Some(mut first) = lock(&self.failure) {
            let _kept = first.get_or_insert(failure);
        }
        self.stop();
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
        driver.link.flush();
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

    /// Tells the disk's progress to the core without waiting for it.
    fn synced(&self, id: WriteId) {
        if let Some(mut synced) = lock(&self.synced) {
            *synced = Some(id);
        }
        self.combine();
    }

    fn hand_over(&self, driver: &mut Driver<L, M>) -> Result<(), Stopped> {
        let synced = lock(&self.synced)
            .map(|mut synced| synced.take())
            .ok_or(Stopped::Panicked)?;
        if let Some(id) = synced {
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

impl<L: Link, M: Machine> Inbox for Shared<L, M> {
    fn propose(&self, command: Vec<u8>, answer: Answer) {
        if self.stopped() {
            return;
        }
        let Some(mut queue) = lock(&self.proposals) else {
            return self.fail(Stopped::Panicked);
        };
        queue.push((command, answer));
        drop(queue);
        self.combine();
    }

    fn change(&self, voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>, answer: Answer) {
        self.work(|driver| driver.change(voters, learners, answer));
    }

    fn deliver(&self, from: NodeId, message: Message) {
        if matches!(message, Message::Snapshot { .. }) {
            return;
        }
        self.work(|driver| driver.step(Event::Received { from, message }));
    }

    fn close(&self) {
        self.stop();
        self.driver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .disk
            .close();
    }

    fn failure(&self) -> Option<Stopped> {
        lock(&self.failure).and_then(|mut failure| failure.take())
    }
}

struct Driver<L, M> {
    core: Core,
    link: L,
    machine: M,
    disk: Disk,
    applied: Index,
    /// The proposals not yet decided, by index, with their term.
    waiting: BTreeMap<Index, (Term, Answer)>,
    started: Instant,
}

impl<L: Link, M: Machine> Driver<L, M> {
    fn step(&mut self, event: Event) -> Result<(), Stopped> {
        let step = self.core.handle(event);
        self.carry(step)
    }

    fn tick(&mut self) -> Result<(), Stopped> {
        let now = self.now();
        self.step(Event::Tick(now))
    }

    fn now(&self) -> Time {
        let elapsed = self.started.elapsed().as_millis();
        Time::from_millis(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }

    fn propose(&mut self, batch: Vec<(Vec<u8>, Answer)>) -> Result<(), Stopped> {
        let (commands, answers): (Vec<_>, Vec<_>) = batch.into_iter().unzip();
        match self.core.propose(commands) {
            Ok((proposed, step)) => {
                self.wait_for(proposed, answers);
                self.carry(step)
            }
            Err(not) => {
                for answer in answers {
                    let _told = answer.send(Outcome::Refused(not));
                }
                Ok(())
            }
        }
    }

    fn change(
        &mut self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
        answer: Answer,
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
                let _told = answer.send(outcome);
                Ok(())
            }
        }
    }

    fn wait_for(&mut self, proposed: Proposed, answers: Vec<Answer>) {
        let mut index = proposed.after();
        for answer in answers {
            let Some(next) = index.next() else {
                return;
            };
            index = next;
            let _earlier = self.waiting.insert(index, (proposed.term(), answer));
        }
    }

    /// Carries out `step` in the order the core asks for: the term and
    /// vote durable first, then the writes queued, then the messages,
    /// then the commit, after which the core may go on with a change of
    /// members.
    fn carry(&mut self, step: Step) -> Result<(), Stopped> {
        let (hard, snapshot, writes, sends, commit) = step.into_parts();
        // The snapshot is everything the replica keeps from now on, with
        // its term and vote and the entries after it.
        let restart = snapshot.map(|snapshot| Restart {
            hard: self.core.hard(),
            base: snapshot.base().clone(),
            entries: snapshot.tail().to_vec(),
        });
        for write in &writes {
            self.overwritten(write);
        }
        self.disk.write(hard, restart, writes)?;
        for outgoing in &sends {
            self.link.send(outgoing.to(), outgoing.message());
        }
        if let Some(commit) = commit {
            self.apply(commit);
            let settled = self.core.settle();
            self.carry(settled)?;
            self.orphan();
        }
        Ok(())
    }

    /// Tells the proposals `write` takes out of the log that they are
    /// lost. Only the leader that proposed an entry writes it, so one the
    /// write replaces, or cuts off past its end, cannot come back.
    fn overwritten(&mut self, write: &Write) {
        let lost: Vec<Index> = self
            .waiting
            .range((Bound::Excluded(write.keep()), Bound::Unbounded))
            .filter(|&(&at, &(term, _))| write.term_at(at) != Some(term))
            .map(|(&at, _)| at)
            .collect();
        for at in lost {
            if let Some((_, answer)) = self.waiting.remove(&at) {
                let _told = answer.send(Outcome::Lost);
            }
        }
    }

    /// Once it stepped down, left out of the members, it learns of no
    /// more commits: its proposals' outcomes are unknown.
    fn orphan(&mut self) {
        if self.waiting.is_empty() || !self.core.left_out() {
            return;
        }
        for (_, answer) in std::mem::take(&mut self.waiting).into_values() {
            let _told = answer.send(Outcome::Unknown);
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
            if let Payload::Command(command) = entry.payload() {
                self.machine.apply(index, command);
            }
            let term = entry.term();
            self.decide(index, term);
        }
    }

    /// Tells the proposals up to `index` what became of them, now that an
    /// entry of `term` committed there.
    fn decide(&mut self, index: Index, term: Term) {
        while let Some(entry) = self.waiting.first_entry() {
            let at = *entry.key();
            if at > index {
                return;
            }
            let (proposed, answer) = entry.remove();
            let committed = at == index && proposed == term;
            let outcome = if committed {
                Outcome::Committed(index)
            } else {
                Outcome::Lost
            };
            let _told = answer.send(outcome);
        }
    }
}

/// The way to the disk's thread.
struct Disk {
    jobs: Option<Sender<Job>>,
}

/// What a journal's restart record holds.
struct Restart {
    hard: Hard,
    base: Base,
    entries: Vec<Entry>,
}

struct Job {
    hard: Option<Hard>,
    restart: Option<Restart>,
    writes: Vec<Write>,
    /// Told once a new term or vote, or a restart, is durable.
    durable: Option<SyncSender<()>>,
}

impl Disk {
    /// Queues `writes`, and `hard` if it changed, after `restart` if a
    /// snapshot takes the place of the log's first entries. Waits only
    /// for `hard` and `restart`.
    fn write(
        &self,
        hard: Option<Hard>,
        restart: Option<Restart>,
        writes: Vec<Write>,
    ) -> Result<(), Stopped> {
        if hard.is_none() && restart.is_none() && writes.is_empty() {
            return Ok(());
        }
        let jobs = self.jobs.as_ref().ok_or(Stopped::DiskLost)?;
        let (durable, done) = if hard.is_some() || restart.is_some() {
            let (durable, done) = mpsc::sync_channel(1);
            (Some(durable), Some(done))
        } else {
            (None, None)
        };
        jobs.send(Job {
            hard,
            restart,
            writes,
            durable,
        })
        .map_err(|_| Stopped::DiskLost)?;
        if let Some(done) = done {
            // The disk's thread drops the sender without telling only when
            // the journal failed, which joining it reports.
            done.recv().map_err(|_| Stopped::DiskLost)?;
        }
        Ok(())
    }

    /// Lets the disk's thread end once it synced what it has.
    fn close(&mut self) {
        drop(self.jobs.take());
    }
}

/// The disk's thread: stops the replica if the journal fails.
fn sync<L: Link, M: Machine>(
    mut journal: Journal,
    queue: Receiver<Job>,
    shared: &Shared<L, M>,
) -> Result<(), JournalError> {
    let served = serve(&mut journal, &queue, shared);
    // A core that waits for a new term or vote to be durable learns that
    // it never will once the queue and its jobs are gone.
    drop(queue);
    if served.is_err() {
        shared.stop();
    }
    served
}

/// The ticker's thread, until `bell` rings or hangs up.
fn tick<L: Link, M: Machine>(bell: &Receiver<()>, pulse: Duration, shared: &Shared<L, M>) {
    while bell.recv_timeout(pulse) == Err(RecvTimeoutError::Timeout) {
        shared.work(Driver::tick);
    }
}

/// Syncs every write that queued up while it synced
/// the last ones, at once.
fn serve<L: Link, M: Machine>(
    journal: &mut Journal,
    queue: &Receiver<Job>,
    shared: &Shared<L, M>,
) -> Result<(), JournalError> {
    while let Ok(first) = queue.recv() {
        let batch: Vec<Job> = std::iter::once(first).chain(queue.try_iter()).collect();
        journal.write(batch.iter().flat_map(Job::records))?;
        journal.sync()?;
        for durable in batch.iter().filter_map(|job| job.durable.as_ref()) {
            let _told = durable.send(());
        }
        if let Some(last) = batch.iter().flat_map(|job| &job.writes).next_back() {
            shared.synced(last.id());
        }
    }
    Ok(())
}

impl Job {
    fn records(&self) -> impl Iterator<Item = Record<'_>> {
        let restart = self.restart.as_ref().map(|restart| Record::Restart {
            hard: restart.hard,
            base: &restart.base,
            entries: &restart.entries,
        });
        self.hard
            .map(Record::Hard)
            .into_iter()
            .chain(restart)
            .chain(self.writes.iter().map(Record::Write))
    }
}

#[cfg(test)]
mod tests;
