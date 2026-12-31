//! The thread that writes the states of a depot, while the member goes on.
//!
//! It does what it is told in turn, one after another: writes a state, and lets
//! states go. So none lets go of what a state being written needs, and each
//! state goes by the one before it, which is on disk by then. The member waits
//! for it only once it is far behind.

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};

use oleaph_hands::give_way;
use parking_lot::Mutex;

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
    works: Option<JoinHandle<()>>,
}

impl Thread {
    fn start(states: States, lasts: Lasts) -> io::Result<Self> {
        let (jobs, told) = channel();
        let (does, done) = channel();
        let work = move || {
            give_way();
            let mut lasts = lasts;
            // What comes after one that failed goes by it: that is not done.
            let _ended = told.into_iter().try_for_each(|job| {
                let did = run(&states, job, &mut lasts);
                let is_done = did.is_ok();
                let is_told = does.send(did).is_ok();
                (is_done && is_told).then_some(())
            });
        };
        let thread = thread::Builder::new().name("oleaph-bft-states".to_owned());
        Ok(Self {
            jobs: Some(jobs),
            done: Mutex::new(done),
            works: Some(thread.spawn(work)?),
        })
    }

    /// What it did next, if that is done.
    fn did(&mut self) -> io::Result<Option<Done>> {
        match self.done.get_mut().try_recv() {
            Ok(done) => done.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(ended()),
        }
    }

    /// What it did next, once it is done.
    fn does(&mut self) -> io::Result<Done> {
        self.done.get_mut().recv().map_err(|_| ended())?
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

fn run(states: &States, job: Job, lasts: &mut Lasts) -> io::Result<Done> {
    match job {
        Job::Write(snapshot) => {
            let written = states.keep(*snapshot, lasts)?;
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
    /// Those written that nobody took yet, the earliest first.
    written: VecDeque<Written>,
    /// How many times it was told to let states go.
    retains: u64,
    /// How many of those it did.
    retained: u64,
}

impl Scribe {
    /// One that writes into `states`, after the state that `lasts` is of.
    pub(super) const fn new(states: States, lasts: Lasts) -> Self {
        Self {
            states,
            lasts,
            thread: None,
            writes: 0,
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
        while self.hear()? {}
        while self.written.is_empty() && self.writes > behind {
            self.wait()?;
        }
        Ok(self.written.pop_front())
    }

    /// How many times it let the states go that it was told to.
    ///
    /// # Errors
    ///
    /// As [`Scribe::written`].
    pub(super) fn retained(&mut self) -> io::Result<u64> {
        while self.hear()? {}
        Ok(self.retained)
    }

    /// Waits until it did all it was told to: what it wrote is still to be
    /// [taken](Scribe::written).
    ///
    /// # Errors
    ///
    /// As [`Scribe::written`].
    pub(super) fn finish(&mut self) -> io::Result<()> {
        while self.writes > 0 || self.retained < self.retains {
            self.wait()?;
        }
        Ok(())
    }

    fn tell(&mut self, job: Job) -> io::Result<()> {
        let thread = match self.thread.take() {
            Some(thread) => thread,
            None => Thread::start(self.states.clone(), std::mem::take(&mut self.lasts))?,
        };
        let jobs = self.thread.insert(thread).jobs.as_ref();
        let told = jobs.is_some_and(|jobs| jobs.send(job).is_ok());
        // It ends early only as it fails: what of comes first.
        while !told && self.hear()? {}
        if told { Ok(()) } else { Err(ended()) }
    }

    /// Takes in one thing it did, if there is one, and says whether there was.
    fn hear(&mut self) -> io::Result<bool> {
        let did = self.thread.as_mut().map(Thread::did).transpose()?;
        let did = did.flatten().map(|done| self.note(done));
        Ok(did.is_some())
    }

    /// Waits until it did one thing more.
    fn wait(&mut self) -> io::Result<()> {
        let done = self.thread.as_mut().ok_or_else(ended)?.does()?;
        self.note(done);
        Ok(())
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

    use super::{Lasts, Scribe, States};
    use crate::view::Height;

    /// The member learns what the thread did without waiting for it.
    #[test]
    fn a_scribe_hears_of_what_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut scribe = Scribe::new(states, Lasts::default());
        assert!(!scribe.hear().unwrap(), "it was told nothing");
        assert_eq!(scribe.retain(BTreeSet::new(), Height::ZERO).unwrap(), 1);
        let thread = scribe.thread.as_mut().unwrap();
        thread.jobs = None;
        thread.works.take().unwrap().join().unwrap();
        assert!(scribe.hear().unwrap());
        assert_eq!(scribe.retained, 1);
    }
}
