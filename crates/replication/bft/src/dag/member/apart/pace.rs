//! How soon a height runs after the one before it, while the disk is behind.
//!
//! The states at checkpoints are written while the heights after them run. As
//! they come faster than the disk takes them, each height waits a little, and
//! the member's blocks with it, which are no more than the heights that run
//! once many wait. So whoever writes to the shard sees it slow down, where it
//! would stand still at some checkpoint for as long as a state takes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::replica::Backlog;

/// The longest a height waits: the shard is to go on, however slowly.
const LONGEST: Duration = Duration::from_secs(1);

/// Has those that still wait to run do so at once, as the member stops.
#[derive(Debug, Clone, Default)]
pub(super) struct Hurry(Arc<AtomicBool>);

impl Hurry {
    /// From now on.
    pub(super) fn up(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn is_on(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// What has heights wait for the disk.
#[derive(Debug)]
pub(super) struct Pace {
    backlog: Backlog,
    hurry: Hurry,
    /// How long each is to take.
    each: Duration,
    /// How many ran since the last state.
    since: u32,
    /// When the last began.
    last: Instant,
}

impl Pace {
    /// That of a ledger whose states `backlog` tells of, until `hurry`
    /// says to wait no more.
    pub(super) fn new(backlog: Backlog, hurry: Hurry) -> Self {
        Self {
            backlog,
            hurry,
            each: Duration::ZERO,
            since: 0,
            last: Instant::now(),
        }
    }

    /// Waits until the next height is to run, which begins then.
    pub(super) fn next(&mut self) {
        let left = self.each.saturating_sub(self.last.elapsed());
        if !(left.is_zero() || self.hurry.is_on()) {
            self.backlog.wait(left);
        }
        self.last = Instant::now();
        self.since = self.since.saturating_add(1);
    }

    /// Notes that the state after the last height is there to be written.
    pub(super) fn kept(&mut self) {
        self.each = each(self.backlog.apart(), std::mem::take(&mut self.since));
    }
}

/// How long each height takes where states are to come so far `apart`, with as
/// many `heights` between two as there were.
fn each(apart: Duration, heights: u32) -> Duration {
    apart
        .checked_div(heights)
        .map_or(Duration::ZERO, |each| each.min(LONGEST))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Hurry, Pace, each};
    use crate::replica::Backlog;

    #[test]
    fn heights_share_the_time_between_two_states() {
        let ten = Duration::from_secs(10);
        assert_eq!(each(ten, 2000), Duration::from_millis(5));
        assert_eq!(each(ten, 4), Duration::from_secs(1), "no longer than that");
        assert_eq!(each(ten, 0), Duration::ZERO);
        assert_eq!(each(Duration::ZERO, 4), Duration::ZERO);
    }

    //= docs/cluster.md#when-disks-are-slower-than-writes
    //# each member runs writes more slowly while its own disk is behind
    #[test]
    fn heights_wait_while_a_state_before_the_last_is_to_be_written() {
        let (backlog, hurry) = (Backlog::default(), Hurry::default());
        let mut pace = Pace::new(backlog.clone(), hurry.clone());
        pace.next();
        backlog.tell();
        pace.kept();
        assert_eq!(pace.each, Duration::ZERO, "only the last is");
        pace.next();
        backlog.tell();
        pace.kept();
        assert!(pace.each > Duration::ZERO, "one before it is too");
        assert_eq!(pace.since, 0);

        let step = Duration::from_millis(20);
        pace.each = step;
        let began = pace.last;
        pace.next();
        assert!(pace.last.duration_since(began) >= step);
        assert_eq!(pace.since, 1);

        pace.each = Duration::from_secs(3600);
        hurry.up();
        pace.next();
        assert_eq!(pace.since, 2, "nobody waits as it stops");
    }
}
