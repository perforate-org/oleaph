//! What applies the heights a member's consensus commits: apart from the
//! consensus, on a thread of their own, so that it goes on ordering blocks
//! while they run.
//!
//! The consensus hands over each height in order, with all it takes to
//! apply it, and learns later what became of each, in the same order.
//! Whoever waits for a command hears of it as soon as its height ran, from
//! the thread itself: the consensus may be busy.
//!
//! While heights take long, those the consensus is likely to commit next run
//! before it does ([`Ahead`]), on another thread.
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

use self::ahead::{Ahead, Foretold, Warmth};
use super::holding::Holding;
use super::runner::{By, Due, Executed, Load};
use super::{Ran, Settling};
use crate::checkpoint::Height;
use crate::dag::Subdag;
use crate::replica::Parted;

mod ahead;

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
#[non_exhaustive]
pub enum Applying {
    /// As it commits them, before it goes on.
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
    /// The heights that run ahead, if any do.
    ahead: Option<Arc<Ahead>>,
    /// How many heights it was handed that the consensus did not learn of.
    owed: usize,
    foretold: Foretold,
    warmth: Warmth,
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
        let ahead = match applying {
            Applying::AtOnce => None,
            Applying::Deferred | Applying::Apart(_) => Some(Arc::new(Ahead::of(holding.height()))),
        };
        let stage = Stage {
            holding,
            audience,
            ahead: ahead.clone(),
        };
        let runs = match applying {
            Applying::AtOnce => Until::Committed,
            Applying::Deferred => Until::Told,
            Applying::Apart(wake) => {
                if let Ok(worker) = Worker::start(node, stage.clone(), wake) {
                    return Self::by(Does::Worker(worker), ahead);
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
        Self::by(Does::Asker(asker), ahead)
    }

    fn by(does: Does, ahead: Option<Arc<Ahead>>) -> Self {
        Self {
            does,
            ahead,
            owed: 0,
            foretold: Foretold::default(),
            warmth: Warmth::default(),
        }
    }

    /// Whether the heights to come are to be foretold, by how long the last
    /// took.
    pub(super) const fn foretells(&self) -> bool {
        self.ahead.is_some() && self.warmth.holds()
    }

    /// Learns that the consensus, which handed over the heights up to
    /// `handed`, foresees `foreseen` next, of which `what` says what each
    /// runs: they may run ahead.
    pub(super) fn foretell(
        &mut self,
        handed: Height,
        foreseen: Vec<Subdag>,
        what: impl Fn(&Subdag) -> Option<Load>,
    ) {
        let Some((from, fresh)) = self.foretold.learn(handed, foreseen) else {
            return;
        };
        // Who decides after a change, is not known before it.
        let loads = fresh.iter().map_while(what);
        let loads: Vec<Load> = loads.take_while(|load| !load.changes()).collect();
        if let Some(ahead) = &self.ahead {
            ahead.expect(from, loads);
        }
        self.rehearse();
    }

    /// Lets go of all that was foretold, as the ledger moved on to
    /// `height`, or into another epoch there.
    pub(super) fn restart(&mut self, height: Height) {
        self.foretold.clear();
        if let Some(ahead) = &self.ahead {
            ahead.restart(height);
        }
    }

    /// Runs what may run ahead, if no thread does.
    fn rehearse(&self) {
        if let (Does::Asker(asker), Some(ahead)) = (&self.does, &self.ahead) {
            ahead.run_all(&asker.stage.holding);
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
            self.rehearse();
            return Ok(None);
        };
        self.owed = self.owed.saturating_sub(1);
        let executed = executed?;
        self.warmth.learn(executed.burned());
        Ok(Some(executed))
    }
}

/// Where heights are applied, and who hears of it.
#[derive(Debug, Clone)]
struct Stage {
    holding: Holding,
    audience: Arc<dyn Audience>,
    /// The heights that run ahead, if any do.
    ahead: Option<Arc<Ahead>>,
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
        let ahead = self.ahead.as_deref();
        let rehearsal = ahead.and_then(|ahead| ahead.take(due.load()));
        let refused = rehearsal.as_ref().and(ahead);
        let part = |parted: &Parted| self.audience.part(parted);
        let executed = self.holding.run(due, rehearsal, part)?;
        // What ran after one the ledger did not take, it does not either.
        if executed.by() == By::Ledger {
            refused.map(Ahead::forget).unwrap_or_default();
        }
        Ok(executed)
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
    /// The heights that run ahead.
    ahead: Option<Arc<Ahead>>,
    queue: Option<SyncSender<Due>>,
    done: Receiver<io::Result<Executed>>,
    /// Whether it called for the member to be told, which was not yet.
    called: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The one that runs heights ahead, if it could start.
    forerunner: Option<JoinHandle<()>>,
}

impl Worker {
    /// Starts the thread for `node`, which applies heights on `stage`, and
    /// calls `wake` once it ran some.
    fn start(node: NodeId, stage: Stage, wake: Box<dyn Fn() + Send>) -> io::Result<Self> {
        let (queue, heights) = mpsc::sync_channel(QUEUED);
        let (tell, done) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let calling = Arc::clone(&called);
        let (ahead, holding) = (stage.ahead.clone(), stage.holding.clone());
        let work = move || {
            let calls = || !calling.swap(true, Ordering::AcqRel);
            let call = || calls().then(&wake).unwrap_or_default();
            work(&stage, &heights, &tell, call);
        };
        let name = format!("oleaph-apply-{}", node.get());
        let thread = thread::Builder::new().name(name).spawn(work)?;
        let forerunner = ahead.clone().and_then(|ahead| {
            let named = thread::Builder::new().name(format!("oleaph-ahead-{}", node.get()));
            named.spawn(move || ahead.work(&holding)).ok()
        });
        Ok(Self {
            ahead,
            queue: Some(queue),
            done,
            called,
            thread: Some(thread),
            forerunner,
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
        if let (Some(ahead), Some(forerunner)) = (&self.ahead, self.forerunner.take()) {
            ahead.finish(forerunner);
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
