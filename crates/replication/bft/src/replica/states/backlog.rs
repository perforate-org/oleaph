//! How far the writing of states is behind, for whoever makes more of them.
//!
//! A member that came to checkpoints faster than its disk takes their states
//! would in the end stand still until some are written, and whoever reads it
//! or writes to it with it. Instead it takes longer for each height while it is
//! behind, so that the next checkpoint comes about as the disk is ready for it.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// The states still to be written, which who writes them and who makes more of
/// them share.
#[derive(Debug, Clone)]
pub(crate) struct Backlog(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    /// What the moments are counted from.
    start: Instant,
    queue: Mutex<Queue>,
    /// One was written.
    wrote: Condvar,
}

/// The states still to be written, and how long one takes. Each moment is how
/// long it is after the first.
#[derive(Debug, Default)]
struct Queue {
    /// When each was there to be written, the earliest first.
    told: VecDeque<Duration>,
    /// When the last was written.
    ended: Duration,
    /// How long that took.
    took: Duration,
}

impl Queue {
    fn tell(&mut self, now: Duration) {
        self.told.push_back(now);
    }

    fn wrote(&mut self, now: Duration) {
        let Some(began) = self.began() else {
            return;
        };
        let _written = self.told.pop_front();
        self.took = now.saturating_sub(began);
        self.ended = now;
    }

    /// When the writing of the earliest began.
    fn began(&self) -> Option<Duration> {
        self.told.front().map(|told| self.ended.max(*told))
    }

    /// Whether others are to be written before the last.
    fn is_behind(&self) -> bool {
        self.told.len() > 1
    }

    /// How long the next state is to be in coming, `now` that the last just
    /// came: nothing if all before it are written. With one before it, as long
    /// as the disk takes for a state, by which that stays so, and the longer
    /// the more there are.
    fn apart(&self, now: Duration) -> Duration {
        let Some(began) = self.began().filter(|_| self.is_behind()) else {
            return Duration::ZERO;
        };
        // One being written may take longer than the last.
        let each = self.took.max(now.saturating_sub(began));
        let all = u32::try_from(self.told.len()).unwrap_or(u32::MAX);
        each.saturating_mul(all)
            .checked_div(2)
            .unwrap_or(Duration::ZERO)
    }
}

impl Default for Backlog {
    fn default() -> Self {
        Self(Arc::new(Shared {
            start: Instant::now(),
            queue: Mutex::default(),
            wrote: Condvar::new(),
        }))
    }
}

impl Backlog {
    fn now(&self) -> Duration {
        self.0.start.elapsed()
    }

    /// Notes that one more is there to be written.
    pub(crate) fn tell(&self) {
        self.0.queue.lock().tell(self.now());
    }

    /// Notes that the earliest is written.
    pub(super) fn wrote(&self) {
        self.0.queue.lock().wrote(self.now());
        let _woken = self.0.wrote.notify_all();
    }

    /// How long the next state is to be in coming, now that one just came.
    pub(crate) fn apart(&self) -> Duration {
        self.0.queue.lock().apart(self.now())
    }

    /// Waits for `gap`, or until all but the last state are written.
    pub(crate) fn wait(&self, gap: Duration) {
        let mut queue = self.0.queue.lock();
        let _timed = self
            .0
            .wrote
            .wait_while_for(&mut queue, |queue| queue.is_behind(), gap);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Backlog, Queue};

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn states_come_as_far_apart_as_the_disk_takes_for_one() {
        let mut queue = Queue::default();
        assert_eq!(queue.apart(at(5)), at(0), "none to write");
        queue.tell(at(10));
        assert_eq!(queue.apart(at(10)), at(0), "none before it");
        queue.wrote(at(18));
        queue.wrote(at(19));
        assert_eq!((queue.took, queue.ended), (at(8), at(18)), "one was");

        queue.tell(at(20));
        queue.tell(at(22));
        assert_eq!(queue.apart(at(22)), at(8), "as long as the one before took");
        assert_eq!(
            queue.apart(at(32)),
            at(12),
            "the one being written is slower"
        );
        queue.tell(at(32));
        assert_eq!(queue.apart(at(32)), at(18), "longer with two before it");

        queue.wrote(at(34));
        assert_eq!(queue.took, at(14));
        queue.wrote(at(37));
        assert_eq!(
            queue.took,
            at(3),
            "it began once the one before was written"
        );
        assert_eq!(queue.apart(at(37)), at(0), "only the last is left");
    }

    #[test]
    fn nobody_waits_once_the_states_before_the_last_are_written() {
        let backlog = Backlog::default();
        let long = Duration::from_secs(3600);
        backlog.wait(long);
        backlog.tell();
        backlog.wait(long);
        backlog.tell();
        backlog.wait(Duration::from_millis(1));
        assert!(backlog.0.queue.lock().is_behind(), "it waited its time");
        std::thread::scope(|scope| {
            let _waits = scope.spawn(|| backlog.wait(long));
            backlog.wrote();
        });
        assert_eq!(backlog.apart(), Duration::ZERO);
    }
}
