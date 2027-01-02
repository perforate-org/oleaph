//! The way from the core to its journal: a thread of its own that syncs
//! whatever queued up meanwhile, or, for a replica that something else
//! paces, a queue its pace syncs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

use oleaph_wal::{Protection, Tidy};

use crate::core::{Hard, Keeping, Recall, Time, Until, Witnessed, Write, WriteId};
use crate::journal::{Journal, JournalError, Record};
use crate::log::{Base, Entry, Testimony};

use super::Stopped;
use super::answer::Answer;

/// How often a replica syncs its journal, and so what it counts as held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Syncs {
    /// After each write, before it counts it: an entry a quorum holds is
    /// on a quorum's disks ([`Keeping::Synced`](crate::Keeping::Synced)).
    #[default]
    EachWrite,
    /// At most this long after a write: it counts its log in memory, and
    /// an entry a quorum holds may be on no disk yet ([`Keeping::Loose`](crate::Keeping::Loose)).
    /// A change of members or a [firm](super::Handle::firm) command it syncs at once.
    Every(Duration),
}

/// The way to the journal.
pub(super) enum Disk {
    /// To the disk's thread, until the replica closes it.
    Thread(Option<Jobs>),
    /// To a journal that its pace syncs.
    Paced(Box<Paced>),
}

/// How often a replica is to sync its journal, and how often its disk does:
/// at each write while the replica counts for nothing until its disk holds
/// the log, whatever it is asked.
#[derive(Debug, Default)]
pub(super) struct Paces {
    asked: Syncs,
    set: Syncs,
}

impl Paces {
    /// Has the disk sync as `syncs` says from when [`Paces::set`] next runs,
    /// and tells how the replica keeps its log then.
    pub(super) const fn ask(&mut self, syncs: Syncs) -> Keeping {
        self.asked = syncs;
        match syncs {
            Syncs::EachWrite => Keeping::Synced,
            Syncs::Every(_) => Keeping::Loose,
        }
    }

    /// Has `disk` sync as a replica that recalls as `recall` says must.
    pub(super) fn set(&mut self, recall: Recall, disk: &mut Disk) -> Result<(), Stopped> {
        let due = match recall {
            Recall::Whole | Recall::Forgetful => self.asked,
            Recall::Damaged | Recall::Empty | Recall::Lost | Recall::Founding => Syncs::EachWrite,
        };
        if due != self.set {
            disk.pace(due)?;
            self.set = due;
        }
        Ok(())
    }
}

/// The replica's end of the way to the disk's thread.
pub(super) struct Jobs {
    queue: Sender<Job>,
    rouse: Arc<Rouse>,
}

/// The disk's thread's end of the way.
pub(super) struct Queue {
    jobs: Receiver<Job>,
    rouse: Arc<Rouse>,
}

/// The disk's thread, to wake while it sleeps through its pace's period
/// for a job that somebody waits for. A write nobody waits for wakes no
/// one: it joins the next sync, and a thread woken for each costs the
/// replica's other threads a switch of the core per write.
#[derive(Default)]
struct Rouse {
    thread: OnceLock<Thread>,
    /// Set once the replica let the way go: a wake can be spent on a job
    /// still queued, so the thread must not sleep again after it.
    gone: AtomicBool,
    /// How many times it was woken.
    #[cfg(test)]
    wakes: std::sync::atomic::AtomicU64,
}

impl Rouse {
    /// Names the calling thread as the one to wake.
    fn here(&self) {
        let _named = self.thread.set(std::thread::current());
    }

    fn wake(&self) {
        #[cfg(test)]
        let _before = self.wakes.fetch_add(1, Ordering::Relaxed);
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }

    /// Tells the thread, for good, that the replica let the way go.
    fn leave(&self) {
        self.gone.store(true, Ordering::Release);
        self.wake();
    }

    fn left(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }
}

/// A way from a replica to the disk's thread.
pub(super) fn way() -> (Jobs, Queue) {
    let (queue, jobs) = mpsc::channel();
    let rouse = Arc::new(Rouse::default());
    (
        Jobs {
            queue,
            rouse: Arc::clone(&rouse),
        },
        Queue { jobs, rouse },
    )
}

impl Jobs {
    /// Queues `job`, waking the disk's thread if somebody waits for it.
    fn send(&self, job: Job) -> Result<(), Stopped> {
        let waited_for = job.waited_for();
        self.queue.send(job).map_err(|_| Stopped::DiskLost)?;
        if waited_for {
            self.rouse.wake();
        }
        Ok(())
    }
}

impl Drop for Jobs {
    /// Lets the disk's thread learn, even while it sleeps, that the
    /// replica let it go: the queue goes first, then the wake.
    fn drop(&mut self) {
        let (gone, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.queue, gone));
        self.rouse.leave();
    }
}

impl Queue {
    fn try_recv(&self) -> Result<Job, TryRecvError> {
        self.jobs.try_recv()
    }

    fn recv(&self) -> Result<Job, RecvTimeoutError> {
        oleaph_idle::next(&self.jobs).map_err(|_| RecvTimeoutError::Disconnected)
    }

    /// The next job, if one comes within `wait`.
    fn recv_within(&self, wait: Duration) -> Result<Job, RecvTimeoutError> {
        oleaph_idle::tidy();
        self.jobs.recv_timeout(wait)
    }

    fn try_iter(&self) -> mpsc::TryIter<'_, Job> {
        self.jobs.try_iter()
    }

    /// The next job somebody waits for, or whatever queued by then, once
    /// `wait` is up: the jobs nobody waits for do not wake it.
    pub(super) fn sleeping(&self, wait: Duration) -> Result<Job, RecvTimeoutError> {
        let since = Instant::now();
        loop {
            if self.rouse.left() {
                // What is left queued, then the end: nothing wakes it now.
                return self
                    .jobs
                    .try_recv()
                    .map_err(|_| RecvTimeoutError::Disconnected);
            }
            let left = wait.saturating_sub(since.elapsed());
            std::thread::park_timeout(left);
            match self.jobs.try_recv() {
                Ok(job) => return Ok(job),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) if left.is_zero() => {
                    return Err(RecvTimeoutError::Timeout);
                }
                // Parking may end for no reason, or before `wait` is up.
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// Names the calling thread as the disk's.
    #[cfg(test)]
    pub(super) fn here(&self) {
        self.rouse.here();
    }

    /// How many times the replica woke the disk's thread.
    #[cfg(test)]
    pub(super) fn wakes(&self) -> u64 {
        self.rouse.wakes.load(Ordering::Relaxed)
    }

    /// The next job, waiting at most `wait` for it.
    #[cfg(test)]
    pub(super) fn recv_timeout(&self, wait: Duration) -> Result<Job, RecvTimeoutError> {
        self.jobs.recv_timeout(wait)
    }

    /// The next job, once one comes.
    #[cfg(test)]
    pub(super) fn next(&self) -> Option<Job> {
        self.jobs.recv().ok()
    }

    /// The next job, if one is queued.
    #[cfg(test)]
    pub(super) fn queued(&self) -> Option<Job> {
        self.jobs.try_recv().ok()
    }
}

/// A journal with the writes made since its last sync.
pub(super) struct Paced {
    /// `None` once closed.
    journal: Option<Journal>,
    /// Those not in the journal yet.
    queue: Vec<Job>,
    /// Those in the journal, and not synced: a crash of the process leaves
    /// them, and a power loss does not.
    written: Vec<Job>,
    /// The last write synced that the core was not told of yet.
    synced: Option<WriteId>,
    syncs: Syncs,
    /// When its pace last synced it.
    last: Option<Time>,
}

/// What a journal's restart record holds, and how long writing it waits.
pub(super) struct Restart {
    hard: Hard,
    base: Base,
    entries: Vec<Entry>,
    testimony: Vec<Testimony>,
    until: Until,
}

impl Restart {
    /// A restart record of `hard`, `base`, the `entries` after it and the
    /// records the replica holds as a witness, which a write waits for
    /// `until` it is queued or durable.
    pub(super) fn new(
        hard: Hard,
        (base, entries): (Base, Vec<Entry>),
        testimony: Vec<Testimony>,
        until: Until,
    ) -> Self {
        Self {
            hard,
            base,
            entries,
            testimony,
            until,
        }
    }
}

pub(super) struct Job {
    hard: Option<Hard>,
    restart: Option<Restart>,
    /// Records of writes on the fast path the leader appended, which go
    /// before its writes: a sync of the writes holds them.
    accepted: Vec<Testimony>,
    writes: Vec<Write>,
    /// Told once a new term or vote, or a restart, is durable.
    durable: Option<SyncSender<()>>,
    /// How often to sync from now on, if that changes.
    syncs: Option<Syncs>,
    /// How to protect its records from now on, if that changes.
    protection: Option<Protection>,
    /// Records of writes on the fast path, each with the writer's answer,
    /// which goes once the record is durable.
    witnessed: Vec<(Testimony, Witnessed, Answer<Witnessed>)>,
}

/// What the disk's thread tells the replica.
pub(super) trait Told: Sync {
    /// The disk holds every write up to `id`.
    fn synced(&self, id: WriteId);
    /// The journal failed.
    fn stop(&self);
}

impl Disk {
    /// A disk that `pace` syncs, writing to `journal`.
    pub(super) fn paced(journal: Journal) -> Self {
        Self::Paced(Box::new(Paced {
            journal: Some(journal),
            queue: Vec::new(),
            written: Vec::new(),
            synced: None,
            syncs: Syncs::EachWrite,
            last: None,
        }))
    }

    /// Queues `writes`, after the records `accepted` of the writes on the
    /// fast path among them, and `hard` if it changed, after `restart` if
    /// a snapshot takes the place of the log's first entries. Waits only
    /// for `hard` and `restart`, if each says so.
    pub(super) fn write(
        &mut self,
        hard: Option<(Hard, Until)>,
        restart: Option<Restart>,
        (accepted, writes): (Vec<Testimony>, Vec<Write>),
    ) -> Result<(), Stopped> {
        if hard.is_none() && restart.is_none() && accepted.is_empty() && writes.is_empty() {
            return Ok(());
        }
        let waits = hard.is_some_and(|(_, until)| until == Until::Durable)
            || restart
                .as_ref()
                .is_some_and(|restart| restart.until == Until::Durable);
        let hard = hard.map(|(hard, _)| hard);
        match self {
            Self::Thread(jobs) => {
                let jobs = jobs.as_ref().ok_or(Stopped::DiskLost)?;
                let (durable, done) = if waits {
                    let (durable, done) = mpsc::sync_channel(1);
                    (Some(durable), Some(done))
                } else {
                    (None, None)
                };
                jobs.send(Job {
                    hard,
                    restart,
                    accepted,
                    writes,
                    durable,
                    syncs: None,
                    protection: None,
                    witnessed: Vec::new(),
                })?;
                if let Some(done) = done {
                    // The disk's thread drops the sender without telling
                    // only when the journal failed, which joining it
                    // reports.
                    done.recv().map_err(|_| Stopped::DiskLost)?;
                }
                Ok(())
            }
            Self::Paced(paced) => {
                paced.queue.push(Job {
                    hard,
                    restart,
                    accepted,
                    writes,
                    durable: None,
                    syncs: None,
                    protection: None,
                    witnessed: Vec::new(),
                });
                let waits = waits || paced.queue.iter().any(Job::waits);
                match (waits, paced.syncs) {
                    (true, _) => paced.sync(),
                    // The disk's thread writes at once what it syncs later.
                    (false, Syncs::Every(_)) => paced.record(),
                    (false, Syncs::EachWrite) => Ok(()),
                }
            }
        }
    }

    /// Syncs the writes queued from now on as `syncs` says. A new term
    /// or vote, or a restart, it syncs at once whatever it says.
    pub(super) fn pace(&mut self, syncs: Syncs) -> Result<(), Stopped> {
        match self {
            Self::Thread(jobs) => jobs.as_ref().ok_or(Stopped::DiskLost)?.send(Job {
                hard: None,
                restart: None,
                accepted: Vec::new(),
                writes: Vec::new(),
                durable: None,
                syncs: Some(syncs),
                protection: None,
                witnessed: Vec::new(),
            }),
            Self::Paced(paced) => {
                paced.syncs = syncs;
                Ok(())
            }
        }
    }

    /// Protects the records written from now on as `protection` says.
    pub(super) fn protect(&mut self, protection: Protection) -> Result<(), Stopped> {
        match self {
            Self::Thread(jobs) => jobs.as_ref().ok_or(Stopped::DiskLost)?.send(Job {
                hard: None,
                restart: None,
                accepted: Vec::new(),
                writes: Vec::new(),
                durable: None,
                syncs: None,
                protection: Some(protection),
                witnessed: Vec::new(),
            }),
            Self::Paced(paced) => {
                // What it queued is written at its next sync, after this.
                let journal = paced.journal.as_mut().ok_or(Stopped::DiskLost)?;
                Ok(journal.protect(protection)?)
            }
        }
    }

    /// Writes `testimony`, a record of a write on the fast path, and
    /// answers `answer` with `witnessed` once it is durable, whatever the
    /// pace: a witness counts only what its disk holds.
    pub(super) fn witness(
        &mut self,
        testimony: Testimony,
        witnessed: Witnessed,
        answer: Answer<Witnessed>,
    ) -> Result<(), Stopped> {
        let job = Job {
            hard: None,
            restart: None,
            accepted: Vec::new(),
            writes: Vec::new(),
            durable: None,
            syncs: None,
            protection: None,
            witnessed: vec![(testimony, witnessed, answer)],
        };
        match self {
            Self::Thread(jobs) => jobs.as_ref().ok_or(Stopped::DiskLost)?.send(job),
            Self::Paced(paced) => {
                paced.queue.push(job);
                paced.sync()
            }
        }
    }

    /// Syncs what a paced disk queued, if its pace is due at `now`. The
    /// disk's thread syncs by itself.
    pub(super) fn sync(&mut self, now: Time) -> Result<(), Stopped> {
        match self {
            Self::Thread(_) => Ok(()),
            Self::Paced(paced) => {
                let due = match paced.syncs {
                    Syncs::EachWrite => true,
                    Syncs::Every(period) => paced.last.is_none_or(|last| {
                        now >= last.after(u64::try_from(period.as_millis()).unwrap_or(u64::MAX))
                    }),
                };
                if due {
                    paced.last = Some(now);
                    paced.sync()?;
                }
                Ok(())
            }
        }
    }

    /// The last write a paced disk synced that the core was not told of
    /// yet.
    pub(super) fn take_synced(&mut self) -> Option<WriteId> {
        match self {
            Self::Thread(_) => None,
            Self::Paced(paced) => paced.synced.take(),
        }
    }

    /// Lets the disk's thread end once it synced what it has; syncs what
    /// a paced disk has, then lets its journal go.
    pub(super) fn close(&mut self) -> Result<(), Stopped> {
        match self {
            Self::Thread(jobs) => {
                drop(jobs.take());
                Ok(())
            }
            Self::Paced(paced) => {
                let synced = paced.sync();
                paced.journal = None;
                synced
            }
        }
    }

    /// Drops what a paced disk queued and did not write yet, and lets its
    /// journal go, as a crash of the process would.
    pub(super) fn lose(&mut self) {
        if let Self::Paced(paced) = self {
            paced.queue.clear();
            paced.written.clear();
            paced.journal = None;
        }
    }
}

impl Paced {
    /// Writes what is queued to the journal, and syncs nothing.
    fn record(&mut self) -> Result<(), Stopped> {
        let journal = self.journal.as_mut().ok_or(Stopped::DiskLost)?;
        journal.write(self.queue.iter().flat_map(Job::records))?;
        self.written.append(&mut self.queue);
        Ok(())
    }

    fn sync(&mut self) -> Result<(), Stopped> {
        if self.queue.is_empty() && self.written.is_empty() {
            return Ok(());
        }
        self.record()?;
        let journal = self.journal.as_mut().ok_or(Stopped::DiskLost)?;
        let batch = std::mem::take(&mut self.written);
        journal.sync()?;
        if let Some(last) = batch.iter().flat_map(|job| &job.writes).next_back() {
            self.synced = Some(last.id());
        }
        answer(batch);
        // A paced disk has no idle time of its own: it removes a little of
        // what it deleted after each sync.
        journal.settle()?;
        let _left = journal.tidy()?;
        Ok(())
    }
}

/// The disk's thread: stops the replica if the journal fails.
pub(super) fn sync(
    mut journal: Journal,
    queue: Queue,
    told: &dyn Told,
) -> Result<(), JournalError> {
    queue.rouse.here();
    let served = serve(&mut journal, &queue, told);
    // A core that waits for a new term or vote to be durable learns that
    // it never will once the queue and its jobs are gone.
    drop(queue);
    if served.is_err() {
        told.stop();
    }
    served
}

/// How long nothing is written before the journal gives back the disk space
/// it holds for records to come: a shard that rests would else take as much
/// as one that is written to all the time.
const IDLE: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(10)
};

/// How long the disk's thread keeps looking for a job before it sleeps,
/// while jobs come one at a time.
///
/// A client that waits for each write sends the next one about a round
/// trip after the last answer; a thread that sleeps meanwhile costs that
/// write a wake-up of its own (about 40 µs on one node).
const LOOK: Duration = Duration::from_micros(60);

/// How many jobs the disk's thread took at once last time.
#[derive(Clone, Copy)]
enum Load {
    /// One, or none yet: its writers wait for each answer, so the next job
    /// is worth looking for.
    Alone,
    /// More: jobs queue up while it syncs, and the time it would spend
    /// looking is better left to the threads that make them.
    Crowded,
}

impl Load {
    const fn of(batch: &[Job]) -> Self {
        if batch.len() > 1 {
            Self::Crowded
        } else {
            Self::Alone
        }
    }
}

/// A yield longer than this means another thread wanted the core.
const SLOW_YIELD: Duration = Duration::from_micros(3);

/// How many slow yields the disk's thread takes before it gives the core
/// up and sleeps: one alone is common, a low-priority job that ran.
const SLOW_YIELDS: u8 = 3;

/// The next job, if one comes before it is worth sleeping for one: while
/// they come one at a time it is looked for a while, yielding the core between looks and giving up once
/// others want it (as `RocksDB`'s write thread waits for its leader).
fn look_for_job(queue: &Queue, load: Load) -> Result<Job, TryRecvError> {
    let look = match load {
        Load::Alone => LOOK,
        Load::Crowded => Duration::ZERO,
    };
    let since = Instant::now();
    let mut slow: u8 = 0;
    loop {
        match queue.try_recv() {
            Ok(job) => return Ok(job),
            Err(TryRecvError::Empty) if since.elapsed() < look && slow < SLOW_YIELDS => {
                let yielded = Instant::now();
                std::thread::yield_now();
                if yielded.elapsed() >= SLOW_YIELD {
                    slow = slow.saturating_add(1);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// Syncs every write that queued up while it synced the last ones, at
/// once; or, while it syncs every so often, once that is up or a new term
/// or vote, or a restart, waits for it. Syncs what it owes once the
/// replica lets it go.
fn serve(journal: &mut Journal, queue: &Queue, told: &dyn Told) -> Result<(), JournalError> {
    let mut syncs = Syncs::EachWrite;
    // The last write it wrote and did not sync, and since when it owes
    // one.
    let mut owed: Option<(WriteId, Instant)> = None;
    let mut load = Load::Alone;
    loop {
        let next = match (syncs, owed, journal.tidiness()) {
            // With nothing queued or owed, it removes a little of what it
            // deleted.
            (_, None, Tidy::Untidy) => match queue.try_recv() {
                Ok(first) => Ok(first),
                Err(TryRecvError::Empty) => {
                    let _left = journal.tidy()?;
                    continue;
                }
                Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            },
            (Syncs::Every(period), Some((_, since)), _) => {
                queue.sleeping(period.saturating_sub(since.elapsed()))
            }
            (Syncs::EachWrite | Syncs::Every(_), _, _) => match look_for_job(queue, load) {
                Ok(first) => Ok(first),
                Err(TryRecvError::Empty) => {
                    journal.settle()?;
                    if journal.room() == Tidy::Untidy {
                        queue.recv_within(IDLE)
                    } else {
                        queue.recv()
                    }
                }
                Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            },
        };
        let first = match next {
            Ok(first) => first,
            Err(RecvTimeoutError::Timeout) => {
                if let Some((id, _)) = owed.take() {
                    journal.sync()?;
                    told.synced(id);
                } else {
                    journal.rest()?;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let batch: Vec<Job> = std::iter::once(first).chain(queue.try_iter()).collect();
        load = Load::of(&batch);
        if let Some(changed) = batch.iter().filter_map(|job| job.syncs).next_back() {
            syncs = changed;
        }
        if let Some(protection) = batch.iter().filter_map(|job| job.protection).next_back() {
            journal.protect(protection)?;
        }
        journal.write(batch.iter().flat_map(Job::records))?;
        let last = batch
            .iter()
            .flat_map(|job| &job.writes)
            .next_back()
            .map(Write::id)
            .or_else(|| owed.map(|(id, _)| id));
        let waits = batch.iter().any(Job::waits);
        let due = match (syncs, owed) {
            (Syncs::EachWrite, _) => true,
            (Syncs::Every(period), since) => {
                since.is_some_and(|(_, since)| since.elapsed() >= period)
            }
        };
        if waits || due {
            journal.sync()?;
            for durable in batch.iter().filter_map(|job| job.durable.as_ref()) {
                let _told = durable.send(());
            }
            owed = None;
            if let Some(last) = last {
                told.synced(last);
            }
            answer(batch);
        } else if let Some(last) = last {
            owed = Some((last, owed.map_or_else(Instant::now, |(_, since)| since)));
        }
    }
    if let Some((id, _)) = owed {
        journal.sync()?;
        told.synced(id);
    }
    Ok(())
}

/// Answers the writers whose records `batch` made durable.
fn answer(batch: Vec<Job>) {
    for job in batch {
        for (_, witnessed, answer) in job.witnessed {
            answer.send(witnessed);
        }
    }
}

impl Job {
    /// Whether it writes a restart record.
    #[cfg(test)]
    pub(super) const fn restarts(&self) -> bool {
        self.restart.is_some()
    }

    /// Who waits for it to be durable.
    #[cfg(test)]
    pub(super) const fn durable(&self) -> Option<&SyncSender<()>> {
        self.durable.as_ref()
    }

    /// Whether it is synced at once, however often the disk syncs: somebody
    /// waits for it, or the replica counts it only then.
    fn waits(&self) -> bool {
        self.durable.is_some()
            || !self.witnessed.is_empty()
            || self.writes.iter().any(Write::is_firm)
    }

    /// Whether it is synced at once, or changes how the disk's thread syncs
    /// from now on.
    fn waited_for(&self) -> bool {
        self.waits() || self.syncs.is_some() || self.protection.is_some()
    }

    fn records(&self) -> impl Iterator<Item = Record<'_>> {
        let restart = self.restart.as_ref().map(|restart| Record::Restart {
            hard: restart.hard,
            base: &restart.base,
            entries: &restart.entries,
            testimony: &restart.testimony,
        });
        self.hard
            .map(Record::Hard)
            .into_iter()
            .chain(restart)
            .chain(self.accepted.iter().map(Record::Witness))
            .chain(self.writes.iter().map(Record::Write))
            .chain(
                self.witnessed
                    .iter()
                    .map(|(record, ..)| Record::Witness(record)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use oleaph_wal::disk::power_loss;
    use oleaph_wal::{Options, Tidy};

    use super::{Disk, Load, Told, TryRecvError, look_for_job, sync, way};
    use crate::core::{Hard, Until, WriteId};
    use crate::journal::{Journal, Record};
    use crate::node::Syncs;
    use crate::position::Term;

    /// A replica that is told nothing.
    struct Nobody;

    impl Told for Nobody {
        fn synced(&self, _id: WriteId) {}

        fn stop(&self) {}
    }

    /// The term on a disk that syncs every hour after it took one that the
    /// replica waits for as `until` says, and a power loss.
    fn term_after_a_power_loss(until: Until) -> u64 {
        let dir = tempfile::tempdir().unwrap();
        power_loss::watch(dir.path()).unwrap();
        let (journal, _) = Journal::open(dir.path(), Options::default()).unwrap();
        let mut disk = Disk::paced(journal);
        assert!(
            disk.pace(Syncs::Every(Duration::from_secs(3600))).is_ok(),
            "loose"
        );
        let hard = Hard::new(Term::new(3), None);
        assert!(
            disk.write(Some((hard, until)), None, (Vec::new(), Vec::new()))
                .is_ok()
        );
        disk.lose();
        power_loss::lose(dir.path()).unwrap();
        let (_, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
        recovered.hard.term().get()
    }

    #[test]
    fn a_term_that_the_replica_waits_for_is_synced_however_seldom_the_disk_syncs() {
        assert_eq!(term_after_a_power_loss(Until::Durable), 3);
        assert_eq!(term_after_a_power_loss(Until::Queued), 0, "nobody waits");
    }

    #[test]
    fn a_disk_that_no_job_comes_to_gives_back_what_its_journal_holds() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = Options::default();
        options.segment_size = 64;
        let (mut journal, recovered) = Journal::open(dir.path(), options).unwrap();
        for term in 0..8 {
            let hard = Hard::new(Term::new(term), None);
            journal.write([Record::Hard(hard)]).unwrap();
        }
        journal.rewrite(&recovered).unwrap();
        journal.sync().unwrap();
        while journal.tidy().unwrap() == Tidy::Untidy {}
        assert_eq!(journal.room(), Tidy::Untidy);
        let files = || std::fs::read_dir(dir.path()).unwrap().count();
        let held = files();
        let (_jobs, queue) = way();
        let _thread = std::thread::spawn(move || sync(journal, queue, &Nobody));
        let (_silent, silence) = mpsc::channel::<()>();
        let gave = (0..1_000).any(|_| {
            let _none = silence.recv_timeout(Duration::from_millis(10));
            files() < held
        });
        assert!(gave, "{held} files");
    }

    #[test]
    fn a_disk_that_no_job_comes_to_stops_looking_for_one() {
        for load in [Load::Alone, Load::Crowded] {
            let (jobs, queue) = way();
            let (looked, found) = mpsc::channel();
            let _looker = std::thread::spawn(move || {
                let none = matches!(look_for_job(&queue, load), Err(TryRecvError::Empty));
                let _told = looked.send(none);
            });
            assert_eq!(found.recv_timeout(Duration::from_secs(10)), Ok(true));
            drop(jobs);
        }
    }
}
