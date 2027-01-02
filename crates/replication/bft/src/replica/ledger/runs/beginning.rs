//! Running a call until it is done, or waits.

use oleaph_shard::Applied;
use oleaph_storage::{Abort, Call, Command, Deadline, LogEntry, Outcome, Touches, Tried, Wanted};

use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::rules::apps::{Halted, Origin};

/// What came of a command that was to apply.
pub(in crate::replica::ledger) enum Begun {
    /// It applied.
    Came(Applied),
    /// It is a call that is not done yet.
    Halted,
    /// It is a call that is to wait, and there is no room for one more: whatever
    /// had it made is to make it again.
    Full,
    /// The shard used every version there is.
    Exhausted,
}

impl Begun {
    /// It comes to nothing, for `abort`.
    pub(in crate::replica::ledger) const fn aborted(abort: Abort) -> Self {
        Self::Came(Applied::Data(Outcome::Aborted(abort)))
    }

    /// What was `told` to the apps, if the shard had a version for it.
    pub(in crate::replica::ledger) fn told(told: Option<Outcome>) -> Self {
        told.map_or(Self::Exhausted, |told| Self::Came(Applied::Data(told)))
    }

    /// What comes of `halted` when it cannot wait.
    fn unkept(halted: &Halted) -> Self {
        if halted.goes_again() {
            Self::Full
        } else {
            Self::aborted(halted.refusal())
        }
    }
}

/// What runs a call until it is done, or has it wait.
pub(in crate::replica::ledger) trait Begins {
    /// Applies `command`, made for `origin`, which `tried` ran before its turn, if it
    /// did.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn begin(&mut self, origin: Origin, command: (Command, Option<Tried>)) -> Result<Begun, Fault>;

    /// Runs `halted` in its turn.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn run_halted(&mut self, halted: Halted) -> Result<Begun, Fault>;
}

/// What a call came to where it was tried, in its turn.
struct Traced {
    /// The requests it stopped for.
    wanted: Option<Wanted>,
    touches: Touches,
    burned: u64,
    /// What spares it to run again.
    tried: Option<Tried>,
}

/// The parts of [`Begins`].
trait Traces {
    /// Runs `call` at `now` to see what it stops for and what it touches, and
    /// nothing changes: `None` when it is not to run.
    fn trace(&self, call: &Call, now: Deadline) -> Result<Option<Traced>, Fault>;

    /// What is to be logged of `halted`, and its call, which touched `touches` as it ran at
    /// `now`, if it wrote something only after it paid.
    fn warning(
        &self,
        halted: (&Halted, &Call),
        touches: &Touches,
        now: Deadline,
    ) -> Result<Option<LogEntry>, Fault>;

    /// Applies `halted`, which nothing is in the way of, by its `call`, and what
    /// ran that before, if anything did.
    fn run_through(&mut self, halted: Halted, call: (Call, Option<Tried>)) -> Result<Begun, Fault>;

    /// Has `halted` wait, unless it took too long already at the moment `now`, or
    /// there is no room: `unkept` comes of it then.
    fn keep_halted(&mut self, halted: Halted, now: Deadline, unkept: Begun) -> Begun;
}

impl Begins for Ledger {
    fn begin(
        &mut self,
        origin: Origin,
        (command, tried): (Command, Option<Tried>),
    ) -> Result<Begun, Fault> {
        let (call, tried) = match command {
            // One that asks for a random value does not run.
            Command::Call(call) if !call.awaits_draw() => {
                // What ran it before did so with no answers.
                let recalled = self.apps.recalled(self.state.kv(), &call);
                recalled.map_or_else(|| (call.awaiting(), tried), |call| (call, None))
            }
            other @ (Command::Tick | _) => {
                let applied = self.write(other)?;
                return Ok(applied.map_or(Begun::Exhausted, Begun::Came));
            }
        };
        if !self.apps.has_unfinished() {
            let Some(applied) = self.write_tried(Command::Call(call.clone()), tried)? else {
                return Ok(Begun::Exhausted);
            };
            if !matches!(applied, Applied::Data(Outcome::Aborted(Abort::Wanting))) {
                return Ok(Begun::Came(applied));
            }
        }
        let now = moment(self.receipts.now());
        let until = self.apps.asks_until(&call);
        self.run_halted(Halted::new(origin, call, now).lasting(until))
    }

    fn run_halted(&mut self, halted: Halted) -> Result<Begun, Fault> {
        let now = moment(self.receipts.now());
        let Some(version) = self.allot() else {
            return Ok(Begun::Exhausted);
        };
        let call = halted.call();
        let Some(traced) = self.trace(&call, now)? else {
            return self.run_through(halted, (call, None));
        };
        let area = halted.area().cloned();
        let ran = (&traced.touches, traced.wanted.as_ref());
        if self.apps.holds_up(&halted, ran) {
            self.apps.burn(area.as_ref(), traced.burned);
            let unkept = Begun::unkept(&halted);
            return Ok(self.keep_halted(halted.waiting(traced.touches), now, unkept));
        }
        if let Some(wanted) = traced.wanted {
            self.apps.burn(area.as_ref(), traced.burned);
            // As it stands before it asks: nothing is sent unless it is kept.
            let unkept = Begun::unkept(&halted);
            let asking = halted.asking(((version, now), wanted), traced.touches);
            let asks = asking.map(|asking| self.keep_halted(asking, now, unkept));
            return Ok(asks.unwrap_or(Begun::aborted(Abort::Wanting)));
        }
        if traced.tried.is_none() {
            self.apps.burn(area.as_ref(), traced.burned);
        }
        let warning = self.warning((&halted, &call), &traced.touches, now)?;
        let app = halted.app_name().cloned();
        let came = self.run_through(halted, (call, traced.tried))?;
        if let (Begun::Came(Applied::Data(Outcome::Called { .. })), Some(app), Some(entry)) =
            (&came, app, warning)
        {
            self.apps.log((area.as_ref(), &app), &entry);
        }
        Ok(came)
    }
}

impl Traces for Ledger {
    fn trace(&self, call: &Call, now: Deadline) -> Result<Option<Traced>, Fault> {
        let trials = self
            .state
            .kv()
            .trials((now, self.chances.chance()))
            .tracing();
        let (ran, tried) = if let Some(tried) = self.state.try_call(&trials, call) {
            (tried.ran().clone(), Some(tried))
        } else {
            // One that reaches a graph is told no sooner than it applies, so it
            // runs once more then.
            let Some(ran) = self.reading().trace(call, (now, self.chances.chance()))? else {
                return Ok(None);
            };
            (ran, None)
        };
        Ok(Some(Traced {
            wanted: ran.wanted().cloned(),
            touches: ran.touches().clone(),
            burned: ran.burned(),
            tried,
        }))
    }

    fn warning(
        &self,
        (halted, call): (&Halted, &Call),
        touches: &Touches,
        now: Deadline,
    ) -> Result<Option<LogEntry>, Fault> {
        if !halted.holds() {
            return Ok(None);
        }
        let kept = self.state.kv().resolve(call, now)?;
        Ok(kept.ok().and_then(|kept| halted.late(&kept, now, touches)))
    }

    fn run_through(
        &mut self,
        halted: Halted,
        (call, tried): (Call, Option<Tried>),
    ) -> Result<Begun, Fault> {
        let command = Command::Call(call);
        let Some(applied) = self.write_tried(command, tried)? else {
            return Ok(Begun::Exhausted);
        };
        let now = moment(self.receipts.now());
        let may_pass = matches!(&applied, Applied::Data(Outcome::Aborted(why)) if passes(why));
        if may_pass && halted.has_asked() {
            let unkept = Begun::unkept(&halted);
            return Ok(self.keep_halted(halted.resting(now), now, unkept));
        }
        Ok(Begun::Came(applied))
    }

    fn keep_halted(&mut self, halted: Halted, now: Deadline, unkept: Begun) -> Begun {
        if halted.is_over(now) {
            return match unkept {
                Begun::Full => Begun::aborted(Abort::Crowded),
                other @ (Begun::Came(_) | Begun::Halted | Begun::Exhausted) => other,
            };
        }
        let kept = self.apps.keep_halted(halted);
        kept.map_or(unkept, |()| Begun::Halted)
    }
}

/// Whether a call that came to nothing for `why` may come to something at a
/// later height.
const fn passes(why: &Abort) -> bool {
    matches!(
        why,
        Abort::Conflict { .. } | Abort::Crowded | Abort::Starting
    ) || why.is_passing()
}
