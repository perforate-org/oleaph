//! What applies the heights a member's consensus commits: apart from the
//! consensus, on a thread of their own, so that it goes on ordering blocks
//! while they run.
//!
//! The consensus hands over each height in order, with all it takes to
//! apply it, and learns later what became of each, in the same order.
//! Whoever waits for a command hears of it as soon as its height ran, from
//! the thread itself: the consensus may be busy.
//!
//! A height that may end the epoch, the consensus waits for: who decides
//! the next one depends on it.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};

use oleaph_consensus::NodeId;

use super::holding::Holding;
use super::runner::{Due, Executed};
use super::{Ran, Settling};
use crate::replica::Parted;

#[cfg(test)]
mod tests;

/// How many heights wait to be applied at most: the consensus waits for
/// them once it is that far ahead.
const QUEUED: usize = 16;

/// Whoever hears of a height as soon as it ran.
pub(super) trait Audience: fmt::Debug + Send + Sync {
    /// A height made `parted`, a shard split off: nobody can read yet that
    /// the height ran.
    fn part(&self, parted: &Parted);

    /// A height ran the commands `ran`, and left what `holding` holds.
    fn hear(&self, holding: &Holding, ran: &[Ran]);
}

/// Nobody hears of any.
#[derive(Debug)]
pub(super) struct Nobody;

impl Audience for Nobody {
    fn part(&self, _parted: &Parted) {}

    fn hear(&self, _holding: &Holding, _ran: &[Ran]) {}
}

/// When a member applies the heights its consensus commits.
#[derive(Default)]
#[non_exhaustive]
pub enum Applying {
    /// As it commits them, before it goes on.
    #[default]
    AtOnce,
    /// Once it is told [`Told::Applied`](super::Told::Applied), or many
    /// wait: the same whenever it is told the same, as a simulation tells
    /// it.
    Deferred,
    /// On a thread of their own, which calls this once it ran some: the
    /// member is to be told [`Told::Applied`](super::Told::Applied) soon
    /// after, by another thread. It must not keep the member alive.
    Apart(Box<dyn Fn() + Send>),
}

impl fmt::Debug for Applying {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AtOnce => "AtOnce",
            Self::Deferred => "Deferred",
            Self::Apart(_) => "Apart",
        })
    }
}

/// How far a member that asks what became of the heights it handed over
/// waits for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Until {
    /// Not at all, as it just committed them: it learns of those that ran
    /// at once.
    Committed,
    /// Not at all, as it is told that some ran.
    Told,
    /// Until all ran.
    All,
}

/// What applies the heights, and those the consensus is yet to learn of.
#[derive(Debug)]
pub(super) struct Applier {
    does: Does,
    /// How many heights it was handed that the consensus did not learn of.
    owed: usize,
}

/// What does the work.
#[derive(Debug)]
enum Does {
    /// Whoever asks what became of a height.
    Asker(Asker),
    /// A thread.
    Worker(Worker),
}

impl Applier {
    /// What applies the heights that `holding` is to hold, when `applying`
    /// says, on a thread for `node` if on any, and tells `audience`. If the
    /// thread cannot start, it applies each as the consensus commits it.
    pub(super) fn new(
        (applying, node): (Applying, NodeId),
        holding: Holding,
        audience: Arc<dyn Audience>,
    ) -> Self {
        let stage = Stage { holding, audience };
        let runs = match applying {
            Applying::AtOnce => Until::Committed,
            Applying::Deferred => Until::Told,
            Applying::Apart(wake) => {
                if let Ok(worker) = Worker::start(node, stage.clone(), wake) {
                    let does = Does::Worker(worker);
                    return Self { does, owed: 0 };
                }
                Until::Committed
            }
        };
        let asker = Asker {
            stage,
            runs,
            queue: VecDeque::new(),
            done: VecDeque::new(),
        };
        Self {
            does: Does::Asker(asker),
            owed: 0,
        }
    }

    /// Hands over `due`, the height after the last: it waits while
    /// [`QUEUED`] others wait to be applied.
    ///
    /// # Errors
    ///
    /// When the thread stopped.
    pub(super) fn hand(&mut self, due: Due) -> io::Result<()> {
        match &mut self.does {
            Does::Asker(asker) => asker.hand(due),
            Does::Worker(worker) => worker.hand(due)?,
        }
        self.owed = self.owed.saturating_add(1);
        Ok(())
    }

    /// What became of the next height it was handed, if the consensus did
    /// not learn of it yet, once it ran, waiting for that as `until` says.
    ///
    /// # Errors
    ///
    /// When the height could not be applied, or the thread stopped before
    /// it was.
    pub(super) fn next(&mut self, until: Until) -> io::Result<Option<Executed>> {
        let next = match (&mut self.does, NonZeroUsize::new(self.owed)) {
            (Does::Asker(asker), _) => asker.next(until),
            (Does::Worker(worker), Some(_owed)) => worker.next(until)?,
            // It calls again once it was asked, but nothing is to come.
            (Does::Worker(worker), None) => worker.ran()?,
        };
        let Some(executed) = next else {
            return Ok(None);
        };
        self.owed = self.owed.saturating_sub(1);
        executed.map(Some)
    }
}

/// Where heights are applied, and who hears of it.
#[derive(Debug, Clone)]
struct Stage {
    holding: Holding,
    audience: Arc<dyn Audience>,
}

impl Stage {
    /// Applies `due`, and tells the audience.
    fn run(&self, due: Due) -> io::Result<Executed> {
        let executed = self.apply(due)?;
        let ran = Settling::ran(executed.settling());
        self.audience.hear(&self.holding, ran);
        Ok(executed)
    }

    /// Applies `due`, of which the audience is yet to hear.
    fn apply(&self, due: Due) -> io::Result<Executed> {
        self.holding.run(due, |parted| self.audience.part(parted))
    }
}

/// The heights whoever asks what became of them applies.
#[derive(Debug)]
struct Asker {
    stage: Stage,
    /// When it applies them: when asked so, or for all.
    runs: Until,
    queue: VecDeque<Due>,
    /// What became of those it applied as too many waited.
    done: VecDeque<io::Result<Executed>>,
}

impl Asker {
    fn hand(&mut self, due: Due) {
        self.queue.push_back(due);
        if self.queue.len() > QUEUED
            && let Some(first) = self.queue.pop_front()
        {
            self.done.push_back(self.stage.run(first));
        }
    }

    fn next(&mut self, until: Until) -> Option<io::Result<Executed>> {
        if let Some(done) = self.done.pop_front() {
            return Some(done);
        }
        let runs = until == self.runs || until == Until::All;
        let due = runs.then(|| self.queue.pop_front()).flatten()?;
        Some(self.stage.run(due))
    }
}

/// The thread that applies heights.
#[derive(Debug)]
struct Worker {
    queue: Option<SyncSender<Due>>,
    done: Receiver<io::Result<Executed>>,
    /// Whether it called for the member to be told, which was not yet.
    called: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Starts the thread for `node`, which applies heights on `stage`, and
    /// calls `wake` once it ran some.
    fn start(node: NodeId, stage: Stage, wake: Box<dyn Fn() + Send>) -> io::Result<Self> {
        let (queue, heights) = mpsc::sync_channel(QUEUED);
        let (tell, done) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let calling = Arc::clone(&called);
        let work = move || {
            let calls = || !calling.swap(true, Ordering::AcqRel);
            let call = || calls().then(&wake).unwrap_or_default();
            work(&stage, &heights, &tell, call);
        };
        let name = format!("oleaph-apply-{}", node.get());
        let thread = thread::Builder::new().name(name).spawn(work)?;
        Ok(Self {
            queue: Some(queue),
            done,
            called,
            thread: Some(thread),
        })
    }

    fn hand(&self, due: Due) -> io::Result<()> {
        let queue = self.queue.as_ref().ok_or_else(stopped)?;
        queue.send(due).map_err(|_gone| stopped())
    }

    /// What became of the next height it was handed, waiting for it if
    /// `until` says so.
    fn next(&self, until: Until) -> io::Result<Option<io::Result<Executed>>> {
        match until {
            Until::Committed | Until::Told => self.ran(),
            Until::All => self.done.recv().map(Some).map_err(|_gone| stopped()),
        }
    }

    /// What became of the next height it was handed, if it ran.
    fn ran(&self) -> io::Result<Option<io::Result<Executed>>> {
        // One that runs from here on calls again. What ran before the last
        // call is there to be taken: the swap comes after it.
        let _called = self.called.swap(false, Ordering::AcqRel);
        match self.done.try_recv() {
            Ok(executed) => Ok(Some(executed)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(stopped()),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // With no more to come, the thread ends after those it holds.
        drop(self.queue.take());
        if let Some(thread) = self.thread.take() {
            let _ended = thread.join();
        }
    }
}

/// Applies each of the `heights` on `stage`, tells what became of it, and
/// calls: until no more come, none hears, or one fails, after which the
/// ledger is not to be moved on.
fn work(
    stage: &Stage,
    heights: &Receiver<Due>,
    tell: &Sender<io::Result<Executed>>,
    call: impl Fn(),
) {
    for due in heights {
        let executed = stage.apply(due);
        let settling = executed.as_ref().ok().map(Executed::settling);
        let ran = settling.map(Settling::all_ran);
        // The consensus can learn of a height by when anyone hears of it.
        let heard = tell.send(executed).is_ok();
        if let Some(ran) = &ran {
            stage.audience.hear(&stage.holding, ran);
        }
        call();
        if ran.is_none() || !heard {
            return;
        }
    }
}

/// The failure a thread that stopped is.
fn stopped() -> io::Error {
    io::Error::other("the thread that applies heights stopped")
}
