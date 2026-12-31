//! What it takes to answer a question while others are answered too, and for
//! how long nobody asks it again after.

use std::num::NonZeroUsize;
use std::time::Duration;

use oleaph_storage::Deadline;
use parking_lot::Mutex;

/// How many times as long as it kept a core busy to answer a question nobody
/// asks it again: a tenth of a core at most goes into one.
const REST: u32 = 9;

/// The longest that is.
const MOST_REST: Duration = Duration::from_secs(60);

/// All that are being answered. They share the cores evenly, as far as can be
/// told from here.
#[derive(Debug)]
pub(crate) struct Efforts {
    cores: u32,
    shared: Mutex<Shared>,
}

/// How far those that are being answered came.
#[derive(Debug)]
struct Shared {
    /// How many there are.
    count: u32,
    /// The core time that each has had by [`Shared::at`] that was there from
    /// the start.
    had: Duration,
    at: Deadline,
}

impl Shared {
    /// Counts what each had until `now`.
    fn pass(&mut self, now: Deadline, cores: u32) {
        let passed = now.since(self.at);
        let share = passed.saturating_mul(cores) / self.count.max(cores).max(1);
        self.had = self.had.saturating_add(share);
        self.at = self.at.max(now);
    }
}

impl Efforts {
    /// None yet, on a machine of `cores`.
    pub(crate) fn new(cores: NonZeroUsize) -> Self {
        Self {
            cores: u32::try_from(cores.get()).unwrap_or(u32::MAX),
            shared: Mutex::new(Shared {
                count: 0,
                had: Duration::ZERO,
                at: Deadline::from_nanos(0),
            }),
        }
    }

    /// One more, from `now` until it is dropped.
    pub(crate) fn begin(&self, now: Deadline) -> Effort<'_> {
        let mut shared = self.shared.lock();
        shared.pass(now, self.cores);
        shared.count = shared.count.saturating_add(1);
        Effort {
            efforts: self,
            begun: now,
            before: shared.had,
        }
    }
}

/// One question that is being answered.
#[derive(Debug)]
pub(crate) struct Effort<'efforts> {
    efforts: &'efforts Efforts,
    begun: Deadline,
    /// What each had when it began.
    before: Duration,
}

impl Effort<'_> {
    /// It ended `now`: when the question may be asked again. That is by what
    /// it took itself, not by how long it waited for others. But it rests for
    /// as long as they took together, so that however many there are, they
    /// leave half of the machine to all else.
    pub(crate) fn rested(self, now: Deadline) -> Deadline {
        let mut shared = self.efforts.shared.lock();
        shared.pass(now, self.efforts.cores);
        let own = shared.had.saturating_sub(self.before);
        drop(shared);
        let rest = own.saturating_mul(REST).max(now.since(self.begun));
        now.after(rest.min(MOST_REST))
    }
}

impl Drop for Effort<'_> {
    fn drop(&mut self) {
        let mut shared = self.efforts.shared.lock();
        shared.count = shared.count.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use oleaph_storage::Deadline;

    use super::Efforts;

    fn at(millis: u64) -> Deadline {
        Deadline::from_millis(1_000_000 + millis)
    }

    fn on(cores: usize) -> Efforts {
        Efforts::new(NonZeroUsize::new(cores).unwrap())
    }

    #[test]
    fn one_alone_rests_nine_times_as_long_as_it_took() {
        let efforts = on(4);
        assert_eq!(efforts.begin(at(0)).rested(at(10)), at(100));
        assert_eq!(efforts.begin(at(500)).rested(at(520)), at(700));
    }

    #[test]
    fn as_many_as_there_are_cores_do_not_wait_for_each_other() {
        let efforts = on(2);
        let (one, other) = (efforts.begin(at(0)), efforts.begin(at(0)));
        assert_eq!(one.rested(at(10)), at(100));
        assert_eq!(other.rested(at(10)), at(100));
    }

    #[test]
    fn what_others_took_is_not_counted_as_its_own() {
        let efforts = on(2);
        let mut all: Vec<_> = (0..8).map(|_| efforts.begin(at(0))).collect();
        let first = all.pop().unwrap();
        // A quarter of a core each: 10 ms of the 40.
        assert_eq!(first.rested(at(40)), at(130));
        all.truncate(2);
        // The two that are left have a core each: 20 ms in all.
        assert_eq!(all.pop().unwrap().rested(at(50)), at(230));
    }

    #[test]
    fn a_crowd_rests_for_as_long_as_it_took_together() {
        let efforts = on(1);
        let mut all: Vec<_> = (0..100).map(|_| efforts.begin(at(0))).collect();
        assert_eq!(all.pop().unwrap().rested(at(1_000)), at(2_000));
    }

    #[test]
    fn none_rests_for_longer_than_a_minute() {
        let efforts = on(1);
        let rested = efforts.begin(at(0)).rested(at(30_000));
        assert_eq!(rested, at(90_000));
    }
}
