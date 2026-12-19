//! What applies the heights the consensus commits apart from it, so
//! that the consensus goes on ordering blocks meanwhile: a thread of
//! their own, or a queue the member's driver has it apply now and then.
//!
//! The consensus hands it each height in order and goes on; it learns
//! what became of each in the same order, whenever it is done with it.
//! A height whose effects the consensus needs before it goes on, it
//! waits for: it applies none of those apart.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::JoinHandle;

use super::runner::{Due, Executed};
use crate::checkpoint::Height;
use crate::committee::Vouchers;
use crate::dag::Config;

/// How many heights wait to be applied at most: the consensus waits
/// for them once it falls that far behind.
const QUEUED: usize = 16;

/// A height to apply, with what it is applied under.
#[derive(Debug)]
struct Job {
    height: Height,
    due: Due,
    config: Config,
    vouchers: Vouchers,
}

/// What applies a height: `Due` under its configuration and signers.
pub(super) type Run = Box<dyn Fn(Due, &Config, &Vouchers) -> io::Result<Executed> + Send>;

impl Job {
    /// Applies the height with `run`.
    fn run(self, run: &Run) -> Done {
        (self.height, run(self.due, &self.config, &self.vouchers))
    }
}

/// What became of a height applied apart.
type Done = (Height, io::Result<Executed>);

/// What applies heights apart from the consensus, and how many it was
/// handed that the consensus has not learned the end of.
#[derive(Debug)]
pub(super) struct Apart {
    way: Way,
    owed: usize,
}

/// How it applies them.
enum Way {
    /// On a thread of their own.
    Thread(Worker),
    /// When the consensus asks what became of them: the same every time
    /// the member is driven the same way, as a simulation drives it.
    Held {
        run: Run,
        jobs: VecDeque<Job>,
        done: VecDeque<Done>,
    },
}

impl fmt::Debug for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Thread(worker) => f.debug_tuple("Thread").field(worker).finish(),
            Self::Held { jobs, done, .. } => f
                .debug_struct("Held")
                .field("jobs", jobs)
                .field("done", done)
                .finish_non_exhaustive(),
        }
    }
}

/// The thread that applies heights.
#[derive(Debug)]
struct Worker {
    jobs: Option<SyncSender<Job>>,
    done: Receiver<Done>,
    thread: Option<JoinHandle<()>>,
}

impl Apart {
    /// Starts a thread named `name` that applies heights with `run` and
    /// calls `ran` each time it applied one.
    ///
    /// # Errors
    ///
    /// When the thread cannot start.
    pub(super) fn thread(
        run: Run,
        name: String,
        ran: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (jobs, waiting) = mpsc::sync_channel::<Job>(QUEUED);
        let (tell, done) = mpsc::channel();
        let work = move || apply(&run, &waiting, &tell, ran);
        let thread = std::thread::Builder::new().name(name).spawn(work)?;
        let worker = Worker {
            jobs: Some(jobs),
            done,
            thread: Some(thread),
        };
        Ok(Self {
            way: Way::Thread(worker),
            owed: 0,
        })
    }

    /// Applies heights with `run` only as the consensus asks what
    /// became of them, or once [`QUEUED`] wait.
    pub(super) fn held(run: Run) -> Self {
        Self {
            way: Way::Held {
                run,
                jobs: VecDeque::new(),
                done: VecDeque::new(),
            },
            owed: 0,
        }
    }

    /// Hands it `due`, the ledger's height `height`, to apply under
    /// `config` and `vouchers`: it waits while [`QUEUED`] heights wait.
    ///
    /// # Errors
    ///
    /// When the thread stopped.
    pub(super) fn hand(
        &mut self,
        height: Height,
        due: Due,
        (config, vouchers): (&Config, &Vouchers),
    ) -> io::Result<()> {
        let job = Job {
            height,
            due,
            config: config.clone(),
            vouchers: vouchers.clone(),
        };
        match &mut self.way {
            Way::Thread(worker) => {
                let jobs = worker.jobs.as_ref().ok_or_else(stopped)?;
                jobs.send(job).map_err(|_gone| stopped())?;
            }
            Way::Held { run, jobs, done } => {
                jobs.push_back(job);
                if jobs.len() > QUEUED {
                    done.extend(jobs.pop_front().map(|first| first.run(run)));
                }
            }
        }
        self.owed = self.owed.saturating_add(1);
        Ok(())
    }

    /// What became of the next height it was handed, once it applied
    /// it; with `Wait::Until`, it waits for that. Held heights it
    /// applies now, either way.
    ///
    /// # Errors
    ///
    /// When the thread stopped with heights it owes.
    pub(super) fn next(&mut self, wait: Wait) -> io::Result<Option<Done>> {
        if self.owed == 0 {
            return Ok(None);
        }
        let next = match &mut self.way {
            Way::Thread(worker) => worker.next(wait)?,
            Way::Held { run, jobs, done } => done
                .pop_front()
                .or_else(|| jobs.pop_front().map(|first| first.run(run))),
        };
        if next.is_some() {
            self.owed = self.owed.saturating_sub(1);
        }
        Ok(next)
    }
}

impl Worker {
    /// What became of the next height the thread applied, waiting for
    /// it with `Wait::Until`.
    fn next(&self, wait: Wait) -> io::Result<Option<Done>> {
        match wait {
            Wait::Until => self.done.recv().map(Some).map_err(|_gone| stopped()),
            Wait::No => match self.done.try_recv() {
                Ok(next) => Ok(Some(next)),
                Err(TryRecvError::Empty) => Ok(None),
                Err(TryRecvError::Disconnected) => Err(stopped()),
            },
        }
    }
}

/// Applies each height `waiting` brings with `run` and `tell`s what
/// became of it, then that it `ran`: until no more come, or none hears.
fn apply(run: &Run, waiting: &Receiver<Job>, tell: &mpsc::Sender<Done>, ran: impl Fn()) {
    for job in waiting {
        if tell.send(job.run(run)).is_err() {
            return;
        }
        ran();
    }
}

/// Whether to wait for the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    /// Not at all: only what it already applied.
    No,
    /// Until it applied the height.
    Until,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // With no more heights to come, the thread ends after those it
        // holds.
        drop(self.jobs.take());
        // The thread itself may let the member go last, as it says it
        // applied a height: it ends on its own then.
        let others = self.thread.take();
        let others = others.filter(|thread| thread.thread().id() != std::thread::current().id());
        if let Some(thread) = others {
            let _ended = thread.join();
        }
    }
}

/// The failure a thread that stopped is.
fn stopped() -> io::Error {
    io::Error::other("the thread that applies heights stopped")
}
