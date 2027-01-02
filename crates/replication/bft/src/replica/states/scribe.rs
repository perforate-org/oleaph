//! The thread that writes the states of a depot, while the member goes on.
//!
//! It does what it is told in turn, one after another: writes a state, and lets
//! states go. So none lets go of what a state being written needs, and each
//! state goes by the one before it, which is on disk by then. The member waits
//! for it only once it is far behind.

use std::collections::{BTreeSet, VecDeque};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};
use std::{io, iter};

use oleaph_hands::give_way;
use parking_lot::Mutex;

use super::backlog::Backlog;
use super::graph::Lasts;
use super::{Snapshot, States, Written};
use crate::view::Height;

/// What it is told to do.
#[derive(Debug)]
enum Job {
    /// To write a state.
    Write(Box<Snapshot>),
    /// To let the states go up to the height `until`, but those at `kept`.
    Retain {
        kept: BTreeSet<Height>,
        until: Height,
    },
}

/// What it did.
#[derive(Debug)]
enum Done {
    Wrote(Box<Written>),
    /// It let go of all states up to a height, but those it was to keep.
    Retained,
}

/// The thread, and what it is still to do.
#[derive(Debug)]
struct Thread {
    /// `None` once it is to end.
    jobs: Option<Sender<Job>>,
    /// Never locked: it is only taken from by who has all of this.
    done: Mutex<Receiver<io::Result<Done>>>,
    /// How many of its jobs were not heard of yet.
    owed: usize,
    works: Option<JoinHandle<()>>,
}

impl Thread {
    fn start(states: States, lasts: Lasts, backlog: Backlog) -> io::Result<Self> {
        let (jobs, told) = channel();
        let (does, done) = channel();
        let work = move || {
            give_way();
            let mut lasts = lasts;
            // What comes after one that failed goes by it: that is not done.
            let _ended = told.into_iter().try_for_each(|job| {
                let did = run((&states, &backlog), job, &mut lasts);
                let is_done = did.is_ok();
                let is_told = does.send(did).is_ok();
                (is_done && is_told).then_some(())
            });
        };
        let thread = thread::Builder::new().name("oleaph-bft-states".to_owned());
        Ok(Self {
            jobs: Some(jobs),
            done: Mutex::new(done),
            owed: 0,
            works: Some(thread.spawn(work)?),
        })
    }

    /// Tells it to do `job`.
    ///
    /// # Errors
    ///
    /// When it ended.
    fn tell(&mut self, job: Job) -> io::Result<()> {
        let jobs = self.jobs.as_ref().ok_or_else(ended)?;
        jobs.send(job).map_err(|_| ended())?;
        self.owed = self.owed.saturating_add(1);
        Ok(())
    }

    /// All that it did by now and was not heard of.
    fn did(&mut self) -> io::Result<Vec<Done>> {
        let done = self.done.get_mut();
        let did = iter::from_fn(|| match done.try_recv() {
            Ok(done) => Some(done),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ended())),
        });
        let did = did.collect::<io::Result<Vec<_>>>()?;
        self.owed = self.owed.saturating_sub(did.len());
        Ok(did)
    }

    /// What it did next, once it is done: `None` when it did all of its jobs.
    fn does(&mut self) -> io::Result<Option<Done>> {
        let Some(owed) = self.owed.checked_sub(1) else {
            return Ok(None);
        };
        let done = self.done.get_mut().recv().map_err(|_| ended())??;
        self.owed = owed;
        Ok(Some(done))
    }
}

impl Drop for Thread {
    /// Waits until it did all it was told to.
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.works.take() {
            let _ended = thread.join();
        }
    }
}

fn run((states, backlog): (&States, &Backlog), job: Job, lasts: &mut Lasts) -> io::Result<Done> {
    match job {
        Job::Write(snapshot) => {
            let written = states.keep(*snapshot, lasts)?;
            backlog.wrote();
            Ok(Done::Wrote(Box::new(written)))
        }
        Job::Retain { kept, until } => {
            states.retain(&kept, until)?;
            Ok(Done::Retained)
        }
    }
}

/// Writes states, and lets them go, on a thread of its own, in the order it was
/// told to. Dropping it waits until all is done.
#[derive(Debug)]
pub(super) struct Scribe {
    states: States,
    /// What the graph of the first state goes by.
    lasts: Lasts,
    /// `None` before it is told anything.
    thread: Option<Thread>,
    /// How many states it is still to write.
    writes: usize,
    /// Those, as others learn of them.
    backlog: Backlog,
    /// Those written that nobody took yet, the earliest first.
    written: VecDeque<Written>,
    /// How many times it was told to let states go.
    retains: u64,
    /// How many of those it did.
    retained: u64,
}

impl Scribe {
    /// One that writes into `states`, after the state that `lasts` is of.
    pub(super) fn new(states: States, lasts: Lasts) -> Self {
        Self {
            states,
            lasts,
            thread: None,
            writes: 0,
            backlog: Backlog::default(),
            written: VecDeque::new(),
            retains: 0,
            retained: 0,
        }
    }

    /// Writes `snapshot`, behind.
    ///
    /// # Errors
    ///
    /// When one before could not be written, or the thread not be started.
    pub(super) fn write(&mut self, snapshot: Snapshot) -> io::Result<()> {
        self.backlog.tell();
        self.tell(Job::Write(Box::new(snapshot)))?;
        self.writes = self.writes.saturating_add(1);
        Ok(())
    }

    /// Lets the states go up to the height `until`, but those at `kept`,
    /// behind: once it did, [`Scribe::retained`] is no less than what this
    /// returns.
    ///
    /// # Errors
    ///
    /// As [`Scribe::write`].
    pub(super) fn retain(&mut self, kept: BTreeSet<Height>, until: Height) -> io::Result<u64> {
        self.tell(Job::Retain { kept, until })?;
        self.retains = self.retains.saturating_add(1);
        Ok(self.retains)
    }

    /// The earliest of the states written that was not taken yet. It waits for
    /// one only while more than `behind` are still to be written.
    ///
    /// # Errors
    ///
    /// When one could not be written, or states before it not be deleted.
    pub(super) fn written(&mut self, behind: usize) -> io::Result<Option<Written>> {
        self.hear()?;
        while self.written.is_empty()
            && self.writes > behind
            && let Some(done) = self.does()?
        {
            self.note(done);
        }
        Ok(self.written.pop_front())
    }

    /// How far it is behind.
    pub(super) fn backlog(&self) -> Backlog {
        self.backlog.clone()
    }

    /// How many times it let the states go that it was told to.
    ///
    /// # Errors
    ///
    /// As [`Scribe::written`].
    pub(super) fn retained(&mut self) -> io::Result<u64> {
        self.hear()?;
        Ok(self.retained)
    }

    /// Waits until it did all it was told to: what it wrote is still to be
    /// [taken](Scribe::written).
    ///
    /// # Errors
    ///
    /// As [`Scribe::written`].
    pub(super) fn finish(&mut self) -> io::Result<()> {
        while let Some(done) = self.does()? {
            self.note(done);
        }
        Ok(())
    }

    fn tell(&mut self, job: Job) -> io::Result<()> {
        let thread = if let Some(thread) = self.thread.take() {
            thread
        } else {
            let lasts = std::mem::take(&mut self.lasts);
            Thread::start(self.states.clone(), lasts, self.backlog.clone())?
        };
        let told = self.thread.insert(thread).tell(job);
        if told.is_err() {
            // It ends early only as it fails: what of comes first.
            self.hear()?;
        }
        told
    }

    /// Takes in all that it did by now.
    fn hear(&mut self) -> io::Result<()> {
        let did = self.thread.as_mut().map(Thread::did).transpose()?;
        for done in did.into_iter().flatten() {
            self.note(done);
        }
        Ok(())
    }

    /// What it did next, once it is done, if there is any more.
    fn does(&mut self) -> io::Result<Option<Done>> {
        let done = self.thread.as_mut().map(Thread::does).transpose()?;
        Ok(done.flatten())
    }

    fn note(&mut self, done: Done) {
        match done {
            Done::Wrote(written) => {
                self.writes = self.writes.saturating_sub(1);
                self.written.push_back(*written);
            }
            Done::Retained => self.retained = self.retained.saturating_add(1),
        }
    }
}

fn ended() -> io::Error {
    io::Error::other("the thread that writes the states ended")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use parking_lot::Mutex;

    use super::{Done, Lasts, Scribe, States, Thread, ended};
    use crate::view::Height;

    fn scribe(dir: &tempfile::TempDir) -> Scribe {
        let states = States::open(dir.path().join("states")).unwrap();
        Scribe::new(states, Lasts::default())
    }

    /// The member learns what the thread did without waiting for it.
    #[test]
    fn a_scribe_hears_of_what_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let mut scribe = scribe(&dir);
        assert_eq!(scribe.retained().unwrap(), 0, "it was told nothing");
        let (answers, done) = channel();
        scribe.thread = Some(Thread {
            jobs: None,
            done: Mutex::new(done),
            owed: 3,
            works: None,
        });
        answers.send(Ok(Done::Retained)).unwrap();
        answers.send(Ok(Done::Retained)).unwrap();
        assert_eq!(scribe.retained().unwrap(), 2);
        assert_eq!(scribe.thread.as_ref().unwrap().owed, 1, "one is not done");
        drop(answers);
        assert!(scribe.retained().is_err(), "it ended before it was done");
    }

    #[test]
    fn a_scribe_finishes_all_it_was_told() {
        let dir = tempfile::tempdir().unwrap();
        let mut scribe = scribe(&dir);
        scribe.finish().unwrap();
        assert_eq!(scribe.retain(BTreeSet::new(), Height::ZERO).unwrap(), 1);
        assert_eq!(scribe.retain(BTreeSet::new(), Height::ZERO).unwrap(), 2);
        scribe.finish().unwrap();
        assert_eq!(scribe.retained, 2);
        scribe.finish().unwrap();
    }

    /// The member waits for a state only while too many are to be written.
    #[test]
    fn a_scribe_not_far_behind_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let mut scribe = scribe(&dir);
        let (answers, done) = channel();
        let (go, told) = channel::<()>();
        let works = thread::spawn(move || {
            // Who waits for it nonetheless is told so in the end.
            let _go = told.recv_timeout(Duration::from_secs(5));
            answers.send(Err(ended())).unwrap();
        });
        scribe.thread = Some(Thread {
            jobs: None,
            done: Mutex::new(done),
            owed: 1,
            works: Some(works),
        });
        scribe.writes = 1;
        assert!(scribe.written(1).unwrap().is_none());
        drop(go);
        assert!(scribe.written(0).is_err(), "it is waited for");
    }
}
