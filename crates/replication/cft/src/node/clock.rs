//! The clocks a replica reads, and how one is paced without threads.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::position::Time;

/// The clock a replica reads: the moment now, from any origin.
pub trait Clock: Send + 'static {
    /// The moment now.
    fn now(&self) -> Time;
}

/// The machine's monotonic clock, from the moment the replica started.
#[derive(Debug, Clone, Copy)]
pub struct Wall(Instant);

impl Wall {
    /// A clock whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Default for Wall {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for Wall {
    fn now(&self) -> Time {
        let elapsed = self.0.elapsed().as_millis();
        Time::from_millis(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

/// Paces a replica that runs on no threads of its own.
///
/// Whoever holds it tells the replica the time and syncs its disk, as a
/// simulation does with a clock and disks of its own. Every call does its
/// work before it returns.
#[derive(Clone)]
pub struct Pace(Arc<dyn Paced>);

impl fmt::Debug for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pace")
    }
}

impl Pace {
    /// Paces `paced`.
    pub(super) const fn new(paced: Arc<dyn Paced>) -> Self {
        Self(paced)
    }

    /// Tells the replica its clock's time. Returns how long to wait before
    /// the next call, [`Config::pulse`](crate::Config::pulse) at most, or `None` once the replica
    /// stopped.
    #[must_use = "a replica told the time later than this may lead or stand late"]
    pub fn tick(&self) -> Option<Duration> {
        self.0.tick()
    }

    /// Syncs every write the replica queued, and tells its core.
    pub fn sync(&self) {
        self.0.sync();
    }

    /// Stops the replica as a crash would: what it did not sync is lost.
    /// Its handle takes no more work.
    pub fn crash(&self) {
        self.0.crash();
    }
}

/// What a [`Pace`] reaches, whatever the link and machine.
pub(super) trait Paced: Send + Sync {
    fn tick(&self) -> Option<Duration>;
    fn sync(&self);
    fn crash(&self);
}
