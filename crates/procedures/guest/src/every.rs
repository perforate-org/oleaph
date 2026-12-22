//! Jobs an app runs every so often: what `setInterval` or cron do on one
//! server, on every replica alike. The same as the JS SDK's `every`, with
//! the same maps and timers, so an app may move between the two.
//!
//! An app's code runs only while a call does, so a job is a timer that
//! sets the next one as it fires. Starting and stopping are writes. A job
//! runs in a call of its own, apart from the timer that keeps the job
//! going, so a job that fails fails that run alone and the next one still
//! comes.

use std::num::NonZeroU64;

use oleaph_data::Map;

use crate::call::{Call, Query, Update};
use crate::error::{Error, Failed};
use crate::outcall::{Fired, Timer};

/// The procedures a job's timers call, before the job's name.
const TICK: &str = "every:tick:";
const RUN: &str = "every:run:";

/// Each job's running generation, while it runs.
fn running() -> Map<String, u64> {
    Map::named("oleaph.every")
}

/// How many times each job has been started.
fn started() -> Map<String, i64> {
    Map::named("oleaph.every.started")
}

/// What a job is given: the moment its run was due, in milliseconds
/// since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Due {
    /// When the run was due.
    pub at: u64,
}

/// A job the app runs every `period` milliseconds once it is started.
///
/// ```ignore
/// const SWEEP: Every = Every::new("sweep", NonZeroU64::MIN.saturating_add(86_399_999));
///
/// fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
///     if let Some(answered) = SWEEP.answer(&mut call, |update, due| sweep(update, due.at)) {
///         return answered;
///     }
///     // ...the app's other procedures
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Every {
    name: &'static str,
    period: NonZeroU64,
}

impl Every {
    /// The job `name`, run every `period` milliseconds once started.
    #[must_use]
    pub const fn new(name: &'static str, period: NonZeroU64) -> Self {
        Self { name, period }
    }

    /// Whether the job is started.
    ///
    /// # Errors
    ///
    /// When the database refuses the read.
    pub fn running(&self, query: &Query<'_>) -> Result<bool, Error> {
        Ok(query.get(&running(), &self.name.to_owned())?.is_some())
    }

    /// Starts the job, first due one period from now, unless it is
    /// started already.
    ///
    /// # Errors
    ///
    /// When the database refuses a write: a call that only reads may not
    /// start a job.
    pub fn start(&self, update: &mut Update<'_>) -> Result<(), Error> {
        let first = update.now().saturating_add(self.period.get());
        self.start_at(update, first)
    }

    /// Starts the job, first due at `first`, unless it is started already.
    ///
    /// # Errors
    ///
    /// As [`Every::start`].
    pub fn start_at(&self, update: &mut Update<'_>, first: u64) -> Result<(), Error> {
        if self.running(update)? {
            return Ok(());
        }
        let name = self.name.to_owned();
        let generation = update.add(&started(), &name, 1)?.unsigned_abs();
        let _was = update.put(&running(), &name, &generation)?;
        self.set(update, TICK, generation, first)
    }

    /// Stops the job: a timer it has set comes, but runs nothing.
    ///
    /// # Errors
    ///
    /// When the database refuses the write.
    pub fn stop(&self, update: &mut Update<'_>) -> Result<(), Error> {
        let _was = update.remove(&running(), &self.name.to_owned())?;
        Ok(())
    }

    /// Answers `call` when it is one of this job's timers, running `job`
    /// when the job is due; nothing when the call is another procedure's.
    pub fn answer<F>(&self, call: &mut Call, job: F) -> Option<Result<Vec<u8>, Failed>>
    where
        F: FnOnce(&mut Update<'_>, Due) -> Result<(), Failed>,
    {
        let kind = [TICK, RUN].into_iter().find(|kind| {
            call.name()
                .strip_prefix(kind)
                .is_some_and(|name| name == self.name)
        })?;
        Some(self.fired(call, kind, job))
    }

    fn fired<F>(&self, call: &mut Call, kind: &str, job: F) -> Result<Vec<u8>, Failed>
    where
        F: FnOnce(&mut Update<'_>, Due) -> Result<(), Failed>,
    {
        let (generation, at) = read(Fired::of(call.args())?.context)?;
        let mut update = call.update();
        if update.get(&running(), &self.name.to_owned())? != Some(generation) {
            return Ok(b"stopped".to_vec());
        }
        if kind == RUN {
            job(&mut update, Due { at })?;
            return Ok(b"ran".to_vec());
        }
        self.set(&mut update, RUN, generation, at)?;
        let next = self.after(at, update.now());
        self.set(&mut update, TICK, generation, next)?;
        Ok(b"set".to_vec())
    }

    /// The next moment due after `at` that is still to come at `now`.
    fn after(&self, at: u64, now: u64) -> u64 {
        let period = self.period.get();
        let next = at.saturating_add(period);
        if next > now {
            return next;
        }
        let late = now.saturating_sub(at) % self.period;
        now.saturating_add(period.saturating_sub(late))
    }

    fn set(
        &self,
        update: &mut Update<'_>,
        kind: &str,
        generation: u64,
        at: u64,
    ) -> Result<(), Error> {
        let mut context = generation.to_be_bytes().to_vec();
        context.extend_from_slice(&at.to_be_bytes());
        update.schedule(Timer::new(at, &format!("{kind}{}", self.name)).context(context))
    }
}

/// A timer's generation and moment, from its context.
fn read(context: &[u8]) -> Result<(u64, u64), Failed> {
    let not = || Failed::with("not a job's timer");
    let (generation, at) = context.split_first_chunk::<8>().ok_or_else(not)?;
    let at = <[u8; 8]>::try_from(at).map_err(|_| not())?;
    Ok((u64::from_be_bytes(*generation), u64::from_be_bytes(at)))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::{Every, read};
    use crate::call::Call;

    const HOUR: NonZeroU64 = NonZeroU64::new(3_600_000).unwrap();

    #[test]
    fn the_next_tick_is_the_next_moment_due_still_to_come() {
        let job = Every::new("sweep", HOUR);
        assert_eq!(job.after(1_000, 1_000), 3_601_000, "on time");
        assert_eq!(
            job.after(1_000, 3_700_000),
            7_201_000,
            "late: the next on the grid"
        );
        assert_eq!(
            job.after(1_000, 3_601_000),
            7_201_000,
            "due right now is not to come"
        );
    }

    #[test]
    fn a_job_answers_its_own_timers_alone() {
        let job = Every::new("sweep", HOUR);
        let mut other = Call::__new("every:tick:other".to_owned(), Vec::new(), Vec::new());
        assert!(
            job.answer(&mut other, |_, _| Ok(())).is_none(),
            "another job's"
        );
        let mut prefixed = Call::__new("every:tick:sweeper".to_owned(), Vec::new(), Vec::new());
        assert!(
            job.answer(&mut prefixed, |_, _| Ok(())).is_none(),
            "a longer name's"
        );
        for name in ["every:tick:sweep", "every:run:sweep"] {
            // Not a timer's arguments: answered, as failed, before reading anything.
            let mut own = Call::__new(name.to_owned(), Vec::new(), Vec::new());
            assert!(
                matches!(job.answer(&mut own, |_, _| Ok(())), Some(Err(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_context_reads_back_as_written() {
        let mut context = 7_u64.to_be_bytes().to_vec();
        context.extend_from_slice(&42_u64.to_be_bytes());
        assert_eq!(read(&context).ok(), Some((7, 42)));
        assert!(read(&context[1..]).is_err());
    }
}
