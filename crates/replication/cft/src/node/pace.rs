//! How a replica on no threads of its own is told the time.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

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
    pub(super) fn new(paced: Arc<dyn Paced>) -> Self {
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
