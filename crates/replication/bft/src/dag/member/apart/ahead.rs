//! Heights run before the consensus commits them, on copies of the ledger.
//!
//! The consensus foretells the heights it is likely to commit next
//! ([`Core::foreseen`](crate::dag::Core::foreseen)). Each runs on a copy of
//! what the one before came to, or of the ledger. Once a height is
//! committed that ran so, with the same commands at the same time, the
//! ledger goes on to what the copy came to; one that is committed otherwise
//! runs on the ledger, and all that ran after it is let go.
//!
//! A committed height that waits for many others is as good as foretold, and
//! runs so too. What the ledger does after a height's commands, above all
//! naming the state, takes about as long as they do: the next height need
//! not wait for it, as it runs on a copy that the ledger [lends](Ahead::lend)
//! before. So the two are stages, each on a thread of its own.
//!
//! Most of what a height takes is to run its calls of apps, which may run side
//! by side, and then to write down what they came to, one after another. While
//! one thread does the latter for a height, others run the calls of the next
//! already, on what those of this one are to leave ([`Foreseen`]): Zaptos
//! ([arXiv 2501.10612](https://arxiv.org/abs/2501.10612)) has the stages of its
//! blocks overlap so. Neither height waits for the other's: the one is done
//! though calls of the next still run, and that takes each as it ran. In its turn a call counts only if it found what it would
//! find then ([`Tried`](oleaph_storage::Tried)).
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
use crate::dag::member::runner::{Foreseen, Load, Rehearsal, Rehearsing};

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
    /// The calls of the next to run that ran already.
    foreseen: Foreseen,
    /// The last height the ledger took to run, or was at when it started.
    taken: Height,
    pace: Pace,
    /// How many times what ran, or runs, was let go.
    turn: u64,
    phase: Phase,
}

/// How far the ledger is with the last height it took.
#[derive(Debug, Default)]
enum Pace {
    /// It runs its commands.
    Runs,
    /// It ran them, and this is a copy of what they came to.
    Lends(Rehearsing),
    /// It is done with it.
    #[default]
    Stands,
}

impl Pace {
    /// What the height after it is to run on, if it may run now.
    fn start(&mut self) -> Option<Start> {
        match std::mem::replace(self, Self::Runs) {
            Self::Runs => None,
            Self::Lends(copy) => Some(Start::Copy(copy)),
            Self::Stands => {
                *self = Self::Stands;
                Some(Start::Ledger)
            }
        }
    }
}

/// What a height runs ahead on.
#[derive(Debug)]
enum Start {
    /// A copy of the ledger as it stands.
    Ledger,
    /// This copy of the ledger.
    Copy(Rehearsing),
    /// What the one before it came to.
    Prior(Arc<Rehearsal>),
}

impl Start {
    /// The copy to run on, of the ledger in `holding` if it is to be made.
    fn copy(self, holding: &Holding) -> Option<Rehearsing> {
        match self {
            Self::Ledger => holding.rehearsing(),
            Self::Copy(copy) => Some(copy),
            Self::Prior(prior) => prior.next(),
        }
    }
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

    /// Whether `load` is what is to run at its height, runs, or ran.
    fn holds(&self, load: &Load) -> bool {
        let mut known = self.coming.iter().chain(&self.running);
        known.any(|other| **other == *load) || self.ran.iter().any(|ran| ran.is_of(load))
    }

    /// Goes by `loads` from the height `from` on.
    fn expect(&mut self, from: Height, loads: impl IntoIterator<Item = Arc<Load>>) {
        self.coming.retain(|load| load.height() < from);
        let running = self.running.as_ref();
        if running.is_some_and(|load| load.height() >= from) {
            self.scrap();
        }
        self.ran.retain(|ran| ran.height() < from);
        self.coming.extend(loads);
    }

    /// Whether the height after the last the ledger took is to run, and
    /// does not yet.
    fn awaits(&self) -> bool {
        let next = self.coming.front().map(|load| load.height());
        self.running.is_none() && self.ran.is_empty() && next.is_some() && next == self.taken.next()
    }

    /// The next height to run, with what to run it on.
    fn claim(&mut self) -> Option<(Arc<Load>, Start)> {
        let start = if let Some(prior) = self.ran.back() {
            let next = self.coming.front()?.height();
            (prior.height().next() == Some(next)).then(|| Start::Prior(Arc::clone(prior)))
        } else if self.awaits() {
            self.pace.start()
        } else {
            None
        }?;
        let load = self.coming.pop_front()?;
        self.running = Some(Arc::clone(&load));
        Some((load, start))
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
        self.plan.lock().expect(from, loads);
        let _woken = self.moved.notify_all();
    }

    /// Goes by `load`, which was committed and waits for the heights before
    /// it, unless it does already.
    pub(super) fn follow(&self, load: &Load) {
        let mut plan = self.plan.lock();
        if plan.holds(load) {
            return;
        }
        plan.expect(load.height(), [Arc::new(load.clone())]);
        drop(plan);
        let _woken = self.moved.notify_all();
    }

    /// What `load`, the height the ledger is to run next, came to, if it ran
    /// ahead: it waits for it if it runs now. The heights after it may once
    /// the ledger [lends](Self::lend) what it came to, or is
    /// [done](Self::pass) with it.
    pub(super) fn take(&self, load: &Load) -> Option<Rehearsal> {
        let mut plan = self.plan.lock();
        plan.taken = load.height();
        plan.pace = Pace::Runs;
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

    /// Has the height after the one the ledger took run on what `copy`
    /// gives, what that came to, if it is known and does not run yet.
    pub(super) fn lend(&self, copy: impl FnOnce() -> Option<Rehearsing>) {
        if !self.plan.lock().awaits() {
            return;
        }
        // The plan is free while that is made: only the ledger moves on.
        if let Some(copy) = copy() {
            self.plan.lock().pace = Pace::Lends(copy);
            let _woken = self.moved.notify_all();
        }
    }

    /// Learns that the ledger is done with the height it took.
    pub(super) fn pass(&self) {
        self.plan.lock().pace = Pace::Stands;
        let _woken = self.moved.notify_all();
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
        plan.pace = Pace::Stands;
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

    /// The height after `load`, if it is known and waits.
    fn after(&self, load: &Load) -> Option<Arc<Load>> {
        let next = self.plan.lock().coming.front().cloned()?;
        (load.height().next() == Some(next.height())).then_some(next)
    }

    /// The next to run, once there is one: `None` once it is to finish.
    fn await_claim(&self) -> Option<Claim<'_>> {
        let mut plan = self.plan.lock();
        while plan.phase == Phase::Open {
            if let Some(claim) = self.claim(&mut plan) {
                return Some(claim);
            }
            oleaph_idle::tidy();
            self.moved.wait(&mut plan);
        }
        None
    }

    fn claim(&self, plan: &mut Plan) -> Option<Claim<'_>> {
        let (load, start) = plan.claim()?;
        let foreseen = std::mem::take(&mut plan.foreseen);
        Some(Claim {
            ahead: self,
            turn: plan.turn,
            load,
            start: Some(start),
            foreseen,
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
    /// What to run it on, until it does.
    start: Option<Start>,
    /// Its calls that ran already, until it does: then those of the next.
    foreseen: Foreseen,
    ran: Option<Rehearsal>,
}

impl Claim<'_> {
    /// Runs it, by the ledger in `holding` if on a copy of that. One that
    /// cannot run is for the ledger to.
    fn run(mut self, holding: &Holding) {
        let start = self.start.take();
        let copy = start.and_then(|start| start.copy(holding));
        let calls = (
            std::mem::take(&mut self.foreseen),
            self.ahead.after(&self.load),
        );
        if let Some((ran, foreseen)) = copy.and_then(|copy| copy.run(&self.load, calls)) {
            self.ran = Some(ran);
            self.foreseen = foreseen;
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut plan = self.ahead.plan.lock();
        if plan.turn == self.turn {
            plan.running = None;
            plan.ran.extend(self.ran.take().map(Arc::new));
            plan.foreseen = std::mem::take(&mut self.foreseen);
        }
        drop(plan);
        let _woken = self.ahead.moved.notify_all();
    }
}
