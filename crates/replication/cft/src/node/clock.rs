//! The clocks a replica reads.

use std::time::Instant;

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
