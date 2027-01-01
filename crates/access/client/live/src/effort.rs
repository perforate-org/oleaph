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

/// What part of the machine goes at most into answers that are made anew, in
/// the long run: one of so many. The rest is left to all else, such as the
/// writes that they are made anew for.
const PART: u32 = 2;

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
    /// When the part of the machine that answers may have will have made up
    /// for all that they took so far.
    settled: Deadline,
}

impl Shared {
    /// Counts what each had until `now`.
    fn pass(&mut self, now: Deadline, cores: u32) {
        let passed = now.since(self.at);
        let share = passed
            .saturating_mul(cores)
            .checked_div(self.count.max(cores));
        self.had = self.had.saturating_add(share.unwrap_or_default());
        self.at = self.at.max(now);
    }

    /// One took `own` by `now`. When what all took is made up for.
    fn settle(&mut self, own: Duration, now: Deadline, cores: u32) -> Deadline {
        let length = own.saturating_mul(PART).checked_div(cores);
        self.settled = self.settled.max(now).after(length.unwrap_or_default());
        self.settled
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
                settled: Deadline::from_nanos(0),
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
            before: shared.had,
        }
    }
}

/// One question that is being answered.
#[derive(Debug)]
pub(crate) struct Effort<'efforts> {
    efforts: &'efforts Efforts,
    /// What each had when it began.
    before: Duration,
}

impl Effort<'_> {
    /// It ended `now`: when the question may be asked again. That is by what
    /// it took itself, not by how long it waited for others. But however many
    /// questions there are, they take no more than their part of the machine
    /// together: one is asked again only once what all took is made up for.
    pub(crate) fn rested(self, now: Deadline) -> Deadline {
        let cores = self.efforts.cores;
        let mut shared = self.efforts.shared.lock();
        shared.pass(now, cores);
        let own = shared.had.saturating_sub(self.before);
        let settled = shared.settle(own, now, cores);
        drop(shared);
        let rested = now.after(own.saturating_mul(REST));
        rested.max(settled).min(now.after(MOST_REST))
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
    use std::time::Duration;

    use oleaph_storage::Deadline;

    use super::Efforts;

    fn at(millis: u64) -> Deadline {
        Deadline::from_millis(1_000_000).after(Duration::from_millis(millis))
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
    fn a_crowd_takes_half_of_the_machine() {
        let efforts = on(2);
        let all: Vec<_> = (0..100).map(|_| efforts.begin(at(0))).collect();
        let rested: Vec<_> = all.into_iter().map(|one| one.rested(at(1_000))).collect();
        // 20 ms each, and 2 s in all, of which one core does a second's worth
        // a second.
        assert_eq!(rested.first(), Some(&at(1_180)), "its own rest is longer");
        assert_eq!(rested.last(), Some(&at(3_000)));
        // What was made up for is not held against those who come later.
        assert_eq!(efforts.begin(at(9_000)).rested(at(9_010)), at(9_100));
    }

    #[test]
    fn none_rests_for_longer_than_a_minute() {
        let efforts = on(1);
        let rested = efforts.begin(at(0)).rested(at(30_000));
        assert_eq!(rested, at(90_000));
    }
}
