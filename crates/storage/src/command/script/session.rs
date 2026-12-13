//! A script run one operation at a time: its caller picks each operation
//! from the answers to those before it, as a script written in another
//! language does, and the writes count only once it ends well.

use std::ops::Bound;

use super::holding::{Holding, Overlay};
use super::{Op, ran};
use crate::across::Deadline;
use crate::command::batch::WriteBatch;
use crate::command::txn::KeyRange;
use crate::outcome::{Answer, Failure};

/// Keys with their values, in key order.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// Operations run at one moment on the keys a [`Holding`] holds.
///
/// Each sees what those before it wrote. [`Script::run`](super::Script::run)
/// runs its operations on one; a caller that picks them as it goes runs
/// them on one of its own.
pub struct Session<'held, H> {
    keys: Overlay<'held, H>,
    now: Deadline,
}

impl<H> std::fmt::Debug for Session<'_, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl<'held, H: Holding> Session<'held, H> {
    /// Operations at `now` on the keys `holding` holds, as of the version
    /// before them, with their lifetimes.
    pub const fn new(now: Deadline, holding: &'held mut H) -> Self {
        Self {
            keys: Overlay::new(holding),
            now,
        }
    }

    /// Runs `op` after those run before: its answer, or why it cannot
    /// run. A failed operation writes nothing, and the caller decides
    /// whether the session goes on.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn run(&mut self, op: &Op) -> Result<Result<Answer, Failure>, H::Error> {
        ran(op, &mut self.keys, self.now)
    }

    /// The keys between `start` and `end` that live now, in order, with
    /// their values: as the operations run so far left them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub fn entries(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Entries, H::Error> {
        let range = KeyRange::new(start, end);
        let mut entries = Vec::new();
        for key in self.keys.keys_between(&range)? {
            if let Some((value, lifetime)) = self.keys.held(&key)?
                && lifetime.lives_at(self.now)
            {
                entries.push((key, value));
            }
        }
        Ok(entries)
    }

    /// The moment its operations run at.
    #[must_use]
    pub const fn now(&self) -> Deadline {
        self.now
    }

    /// What the operations run so far wrote.
    #[must_use]
    pub fn into_batch(self) -> WriteBatch {
        self.keys.into_batch()
    }
}
