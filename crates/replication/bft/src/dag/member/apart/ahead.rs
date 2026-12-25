//! Heights run before the consensus commits them, on copies of the ledger.
//!
//! The consensus foretells the heights it is likely to commit next
//! ([`Core::foreseen`](crate::dag::Core::foreseen)). Each runs on a copy of
//! what the one before came to, or of the ledger. Once a height is
//! committed that ran so, with the same commands at the same time, the
//! ledger goes on to what the copy came to; one that is committed otherwise
//! runs on the ledger, and all that ran after it is let go.
//!
//! What runs so changes nothing but the copy, and nobody hears of it: that
//! a height ran ahead is only seen in how soon it is done.

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::JoinHandle;

use parking_lot::{Condvar, Mutex};

use crate::checkpoint::Height;
use crate::dag::Subdag;
use crate::dag::member::holding::Holding;
use crate::dag::member::runner::{Load, Rehearsal};

#[cfg(test)]
mod tests;

/// How many heights run ahead of the last committed one at most.
const FAR: usize = 8;

/// How much fuel the calls of a height burn, at the least, for the heights
/// after it to run ahead: some milliseconds' worth. What a lighter height
/// takes is little beside the trips of a commit, and a copy for each costs a
/// shard that takes many light calls more than it saves: what they write is
/// copied before it changes.
const HEAVY: u64 = 10_000_000;

/// How many heights after such a one do.
const WARM: u32 = 256;

/// Whether the shard's heights take long enough to run ahead, by those
/// that ran: they may, as long as few did.
#[derive(Debug)]
pub(super) struct Warmth(u32);

impl Default for Warmth {
    fn default() -> Self {
        Self(WARM)
    }
}

impl Warmth {
    /// Learns that the calls of a height burned `fuel`.
    pub(super) const fn learn(&mut self, fuel: u64) {
        self.0 = if fuel >= HEAVY {
            WARM
        } else {
            self.0.saturating_sub(1)
        };
    }

    /// Whether they do.
    pub(super) const fn holds(&self) -> bool {
        self.0 > 0
    }
}

/// What the consensus foretold of the heights it did not commit yet.
#[derive(Debug, Default)]
pub(super) struct Foretold(Vec<Subdag>);

impl Foretold {
    /// Learns that the consensus, which handed over the heights up to
    /// `handed`, foresees `foreseen` now, and returns those it did not
    /// foresee before, with the first height that changes.
    pub(super) fn learn(
        &mut self,
        handed: Height,
        mut foreseen: Vec<Subdag>,
    ) -> Option<(Height, Vec<Subdag>)> {
        foreseen.retain(|subdag| subdag.height().is_some_and(|height| height > handed));
        foreseen.truncate(FAR);
        self.0.retain(|subdag| subdag.height() > Some(handed));
        let alike = self.0.iter().zip(&foreseen).take_while(|(a, b)| a == b);
        let alike = alike.count();
        let fresh = foreseen.split_off(alike);
        let gone = self.0.split_off(alike);
        let from = gone.first().or_else(|| fresh.first())?.height()?;
        self.0.extend(fresh.iter().cloned());
        Some((from, fresh))
    }

    /// Forgets all.
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// The heights to run ahead, and those that did.
#[derive(Debug, Default)]
pub(super) struct Ahead {
    plan: Mutex<Plan>,
    /// The plan changed.
    moved: Condvar,
}

#[derive(Debug, Default)]
struct Plan {
    /// Those foretold that did not run, in order.
    coming: VecDeque<Arc<Load>>,
    /// The one that runs now.
    running: Option<Arc<Load>>,
    /// Those that ran, in order, right after the last the ledger took.
    ran: VecDeque<Arc<Rehearsal>>,
    /// The last height the ledger took to run, or was at when it started.
    taken: Height,
    /// How many times what ran, or runs, was let go.
    turn: u64,
    phase: Phase,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Open,
    /// None is to run any more.
    Closed,
}

impl Plan {
    /// Lets go of the height that runs.
    fn scrap(&mut self) {
        self.running = None;
        self.turn = self.turn.wrapping_add(1);
    }

    /// Lets go of all that ran, and of the height that runs.
    fn forget(&mut self) {
        self.ran.clear();
        self.scrap();
    }

    /// What `load` came to, if that is the first that ran; if not, lets go
    /// of all.
    fn pop(&mut self, load: &Load) -> Option<Arc<Rehearsal>> {
        let ran = self.ran.pop_front().filter(|ran| ran.is_of(load));
        if ran.is_none() {
            self.forget();
        }
        ran
    }

    /// The next height to run, with the one that ran before it, if that is
    /// not the ledger's.
    fn claim(&mut self) -> Option<(Arc<Load>, Option<Arc<Rehearsal>>)> {
        let prior = self.ran.back().cloned();
        let last = prior.as_ref().map_or(self.taken, |prior| prior.height());
        let next = self.coming.front()?.height();
        if last.next() != Some(next) {
            return None;
        }
        let load = self.coming.pop_front()?;
        self.running = Some(Arc::clone(&load));
        Some((load, prior))
    }
}

impl Ahead {
    /// None foretold yet of a ledger at `height`.
    pub(super) fn of(height: Height) -> Self {
        let plan = Plan {
            taken: height,
            ..Plan::default()
        };
        Self {
            plan: Mutex::new(plan),
            moved: Condvar::new(),
        }
    }

    /// Goes by `loads` from the height `from` on, in place of what was
    /// foretold of those.
    pub(super) fn expect(&self, from: Height, loads: impl IntoIterator<Item = Load>) {
        let loads: Vec<Arc<Load>> = loads.into_iter().map(Arc::new).collect();
        let mut plan = self.plan.lock();
        plan.coming.retain(|load| load.height() < from);
        let is_running = plan.running.as_ref();
        if is_running.is_some_and(|load| load.height() >= from) {
            plan.scrap();
        }
        plan.ran.retain(|ran| ran.height() < from);
        plan.coming.extend(loads);
        drop(plan);
        let _woken = self.moved.notify_all();
    }

    /// What `load`, the height the ledger is to run next, came to, if it ran
    /// ahead: it waits for it if it runs now. From now on the heights after
    /// it may.
    pub(super) fn take(&self, load: &Load) -> Option<Rehearsal> {
        let mut plan = self.plan.lock();
        plan.taken = load.height();
        plan.coming.retain(|other| other.height() > load.height());
        let found = loop {
            match &plan.running {
                _ if !plan.ran.is_empty() => break plan.pop(load),
                Some(running) if **running == *load => self.moved.wait(&mut plan),
                Some(_) => {
                    plan.scrap();
                    break None;
                }
                None => break None,
            }
        };
        drop(plan);
        let _woken = self.moved.notify_all();
        found.map(Arc::unwrap_or_clone)
    }

    /// Lets go of all that ran ahead: the ledger went another way.
    pub(super) fn forget(&self) {
        self.plan.lock().forget();
        let _woken = self.moved.notify_all();
    }

    /// Lets go of all that was foretold too, as the ledger moved on to
    /// `height`.
    pub(super) fn restart(&self, height: Height) {
        let mut plan = self.plan.lock();
        plan.forget();
        plan.coming.clear();
        plan.taken = height;
    }

    /// Has none run any more, and waits for `worker`, the thread that does
    /// [`work`](Self::work).
    pub(super) fn finish(&self, worker: JoinHandle<()>) {
        self.plan.lock().phase = Phase::Closed;
        let _woken = self.moved.notify_all();
        let _ended = worker.join();
    }

    /// Runs those there are to run now, of the ledger in `holding`.
    pub(super) fn run_all(&self, holding: &Holding) {
        // The plan is free again before one runs: it takes it once it ran.
        let next = || self.claim(&mut self.plan.lock());
        while let Some(claim) = next() {
            claim.run(holding);
        }
    }

    /// Runs those there are and come, until it is to finish.
    pub(super) fn work(&self, holding: &Holding) {
        while let Some(claim) = self.await_claim() {
            claim.run(holding);
        }
    }

    /// The next to run, once there is one: `None` once it is to finish.
    fn await_claim(&self) -> Option<Claim<'_>> {
        let mut plan = self.plan.lock();
        while plan.phase == Phase::Open {
            if let Some(claim) = self.claim(&mut plan) {
                return Some(claim);
            }
            self.moved.wait(&mut plan);
        }
        None
    }

    fn claim(&self, plan: &mut Plan) -> Option<Claim<'_>> {
        let (load, prior) = plan.claim()?;
        Some(Claim {
            ahead: self,
            turn: plan.turn,
            load,
            prior,
            ran: None,
        })
    }
}

/// A height that runs ahead: once this is dropped, nobody waits for it any
/// more, however it ended.
struct Claim<'a> {
    ahead: &'a Ahead,
    turn: u64,
    load: Arc<Load>,
    prior: Option<Arc<Rehearsal>>,
    ran: Option<Rehearsal>,
}

impl Claim<'_> {
    /// Runs it, on what the one before came to, or the ledger in `holding`.
    /// One that cannot run is for the ledger to.
    fn run(mut self, holding: &Holding) {
        let prior = self.prior.take();
        let copy = prior.map_or_else(|| holding.rehearsing(), |prior| prior.next());
        self.ran = copy.and_then(|copy| copy.run(&self.load));
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut plan = self.ahead.plan.lock();
        if plan.turn == self.turn {
            plan.running = None;
            plan.ran.extend(self.ran.take().map(Arc::new));
        }
        drop(plan);
        let _woken = self.ahead.moved.notify_all();
    }
}
