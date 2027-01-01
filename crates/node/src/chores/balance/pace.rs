//! How long a chore waits between steps that take the lock which a replica
//! applies its entries under.

use std::mem;
use std::time::Duration;

/// How many times as long as a step takes the entries get after it, while
/// there are some.
const ENTRIES_GET: u32 = 4;

/// Leaves most of the time to a replica's entries while it applies some: it
/// goes by how far the replica was after each step. A replica that starts
/// again has many to apply before it answers, and steps one right after
/// another would let one through at a time.
#[derive(Debug)]
pub(super) struct Pace<T> {
    applied: T,
}

impl<T: PartialEq> Pace<T> {
    /// Of a replica that applied up to `applied`.
    pub(super) const fn new(applied: T) -> Self {
        Self { applied }
    }

    /// How long to wait after a step that took `took`, by when the replica
    /// applied up to `applied`: not at all when nothing came since the last.
    pub(super) fn after(&mut self, took: Duration, applied: T) -> Duration {
        if self.applied == applied {
            return Duration::ZERO;
        }
        let _before = mem::replace(&mut self.applied, applied);
        took.saturating_mul(ENTRIES_GET)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Pace;

    #[test]
    fn a_chore_waits_only_while_entries_apply() {
        let step = Duration::from_millis(3);
        let mut pace = Pace::new(7);
        assert_eq!(pace.after(step, 7), Duration::ZERO, "none came");
        assert_eq!(pace.after(step, 9), 4 * step, "some did");
        assert_eq!(pace.after(step, 9), Duration::ZERO, "no more");
    }
}
