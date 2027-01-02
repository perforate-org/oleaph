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
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use oleaph_consensus::NodeId;

use self::ahead::{Ahead, Foretold, Warmth};
use self::pace::{Hurry, Pace};
use self::room::Room;
use super::holding::Holding;
use super::runner::{By, Due, Executed, Load, Runner};
use super::{Ran, Settling};
use crate::checkpoint::Height;
use crate::dag::{BlockId, Making, Slot, Standing, Subdag};
use crate::replica::{Fate, Parted};

mod ahead;
mod pace;
pub(super) mod pouring;
mod room;

#[cfg(test)]
mod tests;

/// How many heights may wait to be applied before the member makes no more
/// than a block each time some were: with more, its blocks would only have
/// the commands they carry wait longer. No more ever wait for whoever
/// applies them as it is asked.
const QUEUED: usize = 16;

/// How many heights wait to be applied when another waits long enough to run
/// ahead, though nobody foretold it. One or two wait as those before them
/// are applied and the consensus learns of it; with more, whoever applies
/// them does not keep up. A copy of the ledger to run one on costs more than
/// it saves until then.
const CROWDED: usize = 4;

/// How many heights wait to be applied when what the member is given waits
/// too long: another member runs it sooner.
const LATE: usize = 64;

/// Whoever hears of a height as soon as it ran.
pub(super) trait Audience: fmt::Debug + Send + Sync {
    /// A height made `parted`, a shard split off: nobody can read yet that
    /// the height ran. Whoever starts it says when it is on disk
    /// ([`Parted::tell`]).
    fn part(&self, parted: &Parted);

    /// A height ran the commands `ran`, which nobody learned of yet. It sets
    /// apart whoever waits for those: they hear of it once the consensus
    /// learned of the height, whoever that has hear no more.
    fn gather<'a>(&'a self, ran: &'a [Ran]) -> Telling<'a>;
}

/// Tells whoever hears of a height, by what the ledger holds now.
pub(super) type Telling<'a> = Box<dyn FnOnce(&Holding) + 'a>;

/// Nobody hears of any.
#[derive(Debug)]
pub(super) struct Nobody;

impl Audience for Nobody {
    /// No node starts it.
    fn part(&self, parted: &Parted) {
        parted.tell(Fate::Kept);
    }

    fn gather<'a>(&'a self, _ran: &'a [Ran]) -> Telling<'a> {
        Box::new(|_holding| ())
    }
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
    /// How many the consensus learned of since the member was last told
    /// whether to make blocks.
    learned: usize,
    foretold: Foretold,
    /// The leader blocks what was foretold goes by.
    leaders: Vec<(Slot, BlockId)>,
    warmth: Warmth,
    /// What it last said of the member's making blocks.
    making: Making,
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
            learned: 0,
            foretold: Foretold::default(),
            leaders: Vec::new(),
            warmth: Warmth::default(),
            making: Making::default(),
        }
    }

    /// Whether the heights to come are to be foretold, by how long the last
    /// took: not while `waiting` of those before are yet to be handed over.
    pub(super) const fn foretells(&self, waiting: usize) -> bool {
        self.ahead.is_some() && self.warmth.holds() && waiting == 0
    }

    /// Learns that the consensus, which handed over the heights up to
    /// `handed`, holds `leaders` of the slots it is to decide next, by which
    /// it foresees what `foresee` gives, and of which `what` says what each
    /// runs: they may run ahead. By the same leaders it foresees the same.
    pub(super) fn foretell(
        &mut self,
        handed: Height,
        (leaders, foresee): (
            Vec<(Slot, BlockId)>,
            impl FnOnce(&[(Slot, BlockId)]) -> Vec<Subdag>,
        ),
        what: impl Fn(&Subdag) -> Option<Load>,
    ) {
        if leaders == self.leaders {
            return;
        }
        let foreseen = foresee(&leaders);
        self.leaders = leaders;
        let Some((from, fresh)) = self.foretold.learn(handed, foreseen) else {
            return;
        };
        let loads = fresh.iter().map_while(what);
        let loads: Vec<Load> = loads.take_while(Load::runs_ahead).collect();
        if let Some(ahead) = &self.ahead {
            ahead.expect(from, loads);
        }
        self.rehearse();
    }

    /// Lets go of all that was foretold, as the ledger moved on to
    /// `height`, or into another epoch there.
    pub(super) fn restart(&mut self, height: Height) {
        self.foretold.clear();
        self.leaders.clear();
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

    /// Whether the member is to make blocks from now on, by how many heights
    /// wait, `waiting` of them yet to be handed over: `None` while that is as it last said. With many, a block each
    /// time the consensus learned that some ran.
    pub(super) fn turned(&mut self, waiting: usize) -> Option<Making> {
        let learned = std::mem::take(&mut self.learned);
        let now = match (self.owed.saturating_add(waiting) > QUEUED, learned) {
            (false, _) => Making::Goes,
            (true, 0) if self.making == Making::Once => return None,
            (true, 0) => Making::Halts,
            (true, _) => {
                self.making = Making::Once;
                return Some(Making::Once);
            }
        };
        (std::mem::replace(&mut self.making, now) != now).then_some(now)
    }

    /// Whether the heights that wait, `waiting` of them yet to be handed over,
    /// let the member run what it is given in time.
    pub(super) const fn standing(&self, waiting: usize) -> Standing {
        if self.owed.saturating_add(waiting) > LATE {
            Standing::Behind
        } else {
            Standing::Abreast
        }
    }

    /// Hands over `due`, the height after the last: it waits for those
    /// before it only while they take all the [`Room`] there is.
    ///
    /// # Errors
    ///
    /// When the thread stopped.
    pub(super) fn hand(&mut self, due: Due) -> io::Result<()> {
        // Whoever decides after a change is not known before it.
        if let Some(ahead) = &self.ahead
            && self.owed >= CROWDED
            && due.load().runs_ahead()
        {
            ahead.follow(due.load());
        }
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
        self.learned = self.learned.saturating_add(1);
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
        self.audience.gather(ran)(&self.holding);
        Ok(executed)
    }

    /// Applies `due`, of which the audience is yet to hear.
    fn apply(&self, due: Due) -> io::Result<Executed> {
        let ahead = self.ahead.as_deref();
        let rehearsal = ahead.and_then(|ahead| ahead.take(due.load()));
        let refused = rehearsal.as_ref().and(ahead);
        let ran = |by, runner: &Runner| {
            // What ran after one the ledger did not take, it does not either.
            if by == By::Ledger {
                refused.map(Ahead::forget).unwrap_or_default();
            }
            if let Some(ahead) = ahead {
                ahead.lend(|| runner.rehearsing());
            }
        };
        let part = |parted: &Parted| self.audience.part(parted);
        let executed = self.holding.run(due, rehearsal, ran, part)?;
        ahead.map(Ahead::pass).unwrap_or_default();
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
    queue: Option<Sender<Due>>,
    /// What the heights in the queue take.
    room: Room,
    done: Receiver<io::Result<Executed>>,
    /// Whether it called for the member to be told, which was not yet.
    called: Arc<AtomicBool>,
    hurry: Hurry,
    thread: Option<JoinHandle<()>>,
    /// The one that runs heights ahead, if it could start.
    forerunner: Option<JoinHandle<()>>,
}

impl Worker {
    /// Starts the thread for `node`, which applies heights on `stage`, and
    /// calls `wake` once it ran some.
    fn start(node: NodeId, stage: Stage, wake: Box<dyn Fn() + Send>) -> io::Result<Self> {
        let (queue, heights) = mpsc::channel();
        let room = Room::new();
        let (tell, done) = mpsc::channel();
        let called = Arc::new(AtomicBool::new(false));
        let calling = Arc::clone(&called);
        let (ahead, holding) = (stage.ahead.clone(), stage.holding.clone());
        let taken = room.clone();
        let hurry = Hurry::default();
        let backlog = holding.look(|runner| runner.archive().backlog());
        let pace = Pace::new(backlog, hurry.clone());
        let work = move || {
            let _cleared = taken.until_dropped();
            let calls = || !calling.swap(true, Ordering::AcqRel);
            let call = || calls().then(&wake).unwrap_or_default();
            work(&stage, (&heights, &taken, pace), &tell, call);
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
            room,
            done,
            called,
            hurry,
            thread: Some(thread),
            forerunner,
        })
    }

    fn hand(&self, due: Due) -> io::Result<()> {
        let queue = self.queue.as_ref().ok_or_else(stopped)?;
        self.room.take(due.load().size());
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
        self.hurry.up();
        if let Some(thread) = self.thread.take() {
            let _ended = thread.join();
        }
        if let (Some(ahead), Some(forerunner)) = (&self.ahead, self.forerunner.take()) {
            ahead.finish(forerunner);
        }
    }
}

/// Applies each of the `heights` on `stage`, as soon as `pace` lets it, gives
/// back the `room` it took, tells what became of it, and calls: until no more come, none hears, or
/// one fails, after which the ledger is not to be moved on.
fn work(
    stage: &Stage,
    (heights, room, mut pace): (&Receiver<Due>, &Room, Pace),
    tell: &Sender<io::Result<Executed>>,
    call: impl Fn(),
) {
    while let Ok(due) = oleaph_idle::next(heights) {
        let size = due.load().size();
        let keeps_state = due.keeps_state();
        pace.next();
        let executed = stage.apply(due);
        if keeps_state {
            pace.kept();
        }
        room.give(size);
        let settling = executed.as_ref().ok().map(Executed::settling);
        let ran = settling.map(Settling::all_ran);
        let telling = ran.as_deref().map(|each| stage.audience.gather(each));
        // The consensus can learn of a height by when anyone hears of it.
        let heard = tell.send(executed).is_ok();
        let is_run = telling.map(|tells| tells(&stage.holding)).is_some();
        call();
        if !(is_run && heard) {
            return;
        }
    }
}

/// The failure a thread that stopped is.
fn stopped() -> io::Error {
    io::Error::other("the thread that applies heights stopped")
}
