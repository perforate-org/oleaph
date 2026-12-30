//! How often each of many may do something.
//!
//! Each has a budget that refills with time, as a leaky bucket's does (the
//! generic cell rate algorithm). All that is kept of one is the moment from
//! which it is full again, and nothing at all once that is past. So a full
//! table loses nothing by forgetting those who rest; while none does, a
//! newcomer is not counted. It may go too fast then, but nobody is ever said
//! to be faster than it was.

use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

/// Those whose budgets are kept at once.
const MOST: usize = 16 << 10;
/// How long passes at least between two searches of a full table for those
/// who rest: were each newcomer to search it, a crowd of them would cost as
/// much as what is counted.
const SEARCHES: Duration = Duration::from_secs(1);

/// How long after the counting began something is.
pub type Moment = Duration;

/// How often something may happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// Once in so long, for good.
    every: Duration,
    /// As often at once as it may in so long.
    spare: Duration,
}

impl Pace {
    /// Once in `every`, for good, and as often at once as in `spare`.
    pub(crate) const fn once_in(every: Duration, spare: Duration) -> Self {
        Self { every, spare }
    }

    /// `times` at once, and as many in all of `per` for good.
    #[must_use]
    pub fn of(times: NonZeroU32, per: Duration) -> Self {
        Self {
            every: per.checked_div(times.get()).unwrap_or(per),
            spare: per,
        }
    }

    /// How often it may happen in `long`, for good.
    #[must_use]
    pub fn in_all_of(self, long: Duration) -> u128 {
        let every = self.every.as_nanos();
        long.as_nanos().checked_div(every).unwrap_or_default()
    }

    /// How often it may happen at once, after a rest.
    #[must_use]
    pub fn at_once(self) -> u128 {
        self.in_all_of(self.spare)
    }

    /// When the budget is full again that was to be so at `full`, once
    /// something more takes of it at `now`.
    ///
    /// # Errors
    ///
    /// When it has too little left, [`Spent`].
    fn after(self, full: Moment, now: Moment) -> Result<Moment, Spent> {
        let full = full.max(now).saturating_add(self.every);
        match full.saturating_sub(now).checked_sub(self.spare) {
            Some(again) if !again.is_zero() => Err(Spent { again }),
            _ => Ok(full),
        }
    }
}

/// How much of something may be used up, where how much one time uses is known
/// once it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowance {
    whole: NonZeroU64,
    per: Duration,
}

impl Allowance {
    /// `whole` at once, and as much in all of `per` for good.
    #[must_use]
    pub const fn new(whole: NonZeroU64, per: Duration) -> Self {
        Self { whole, per }
    }

    /// How long a budget takes to refill by `used`.
    fn refills(self, used: u64) -> Duration {
        let nanos = self.per.as_nanos().saturating_mul(used.into());
        let nanos = nanos.div_ceil(u128::from(self.whole.get()));
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }
}

/// Too little of a budget is left for once more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spent {
    again: Duration,
}

impl Spent {
    /// How long until there is enough.
    #[must_use]
    pub const fn again(self) -> Duration {
        self.again
    }
}

/// The budgets of those named by a `K`, as many as there is room for.
#[derive(Debug)]
pub struct Budgets<K> {
    /// When each is full again.
    full: BTreeMap<K, Moment>,
    /// When it was last searched for those that are.
    searched: Option<Moment>,
}

impl<K> Default for Budgets<K> {
    fn default() -> Self {
        Self {
            full: BTreeMap::new(),
            searched: None,
        }
    }
}

impl<K: Ord> Budgets<K> {
    /// Takes of the budget of `whom`, which refills at `pace`, for once at
    /// `now`.
    ///
    /// # Errors
    ///
    /// When it has too little left, [`Spent`]: it took nothing.
    pub fn take(&mut self, whom: K, pace: Pace, now: Moment) -> Result<(), Spent> {
        let full = self.look(&whom, pace, now)?;
        if self.has(&whom) || self.has_room(now) {
            let _before = self.full.insert(whom, full);
        }
        Ok(())
    }

    /// When the budget of `whom` would be full again once it took of it.
    ///
    /// # Errors
    ///
    /// As [`Self::take`].
    pub fn look(&self, whom: &K, pace: Pace, now: Moment) -> Result<Moment, Spent> {
        let full = self.full.get(whom).copied();
        pace.after(full.unwrap_or(now), now)
    }

    /// Looks whether some is left at `now` of what `whom` may use up.
    ///
    /// # Errors
    ///
    /// When nothing is, [`Spent`].
    pub fn left(&self, whom: &K, most: Allowance, now: Moment) -> Result<(), Spent> {
        let owed = self.full.get(whom).copied().unwrap_or(now);
        let over = owed.saturating_sub(now).checked_sub(most.per);
        over.map_or(Ok(()), |over| {
            // A moment later, some is.
            let again = over.saturating_add(Duration::from_nanos(1));
            Err(Spent { again })
        })
    }

    /// Notes that `whom` `used` so much of what they may at `now`, be it more
    /// than was left: then they wait for longer.
    pub fn owe(&mut self, whom: K, (most, used): (Allowance, u64), now: Moment) {
        let refills = most.refills(used);
        if refills.is_zero() || !(self.has(&whom) || self.has_room(now)) {
            return;
        }
        let full = self.full.entry(whom).or_insert(now);
        *full = now.max(*full).saturating_add(refills);
    }

    /// Whether the budget of `whom` is kept.
    #[must_use]
    pub fn has(&self, whom: &K) -> bool {
        self.full.contains_key(whom)
    }

    /// How many are kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.full.len()
    }

    /// Whether none is.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.full.is_empty()
    }

    /// Forgets those that are full at `now`: nothing is lost with them.
    pub fn forget(&mut self, now: Moment) {
        self.full.retain(|_, full| *full > now);
    }

    /// Whether there is room for the budget of one more, once those that are
    /// full at `now` are forgotten.
    fn has_room(&mut self, now: Moment) -> bool {
        if self.full.len() < MOST {
            return true;
        }
        let searched = self.searched.map(|then| now.saturating_sub(then));
        if searched.is_some_and(|ago| ago < SEARCHES) {
            return false;
        }
        self.searched = Some(now);
        self.forget(now);
        self.full.len() < MOST
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Allowance, Budgets, MOST, Pace, Spent};

    const fn millis(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// Four a second, and eight at once.
    const PACE: Pace = Pace::once_in(millis(250), millis(2_000));
    const START: Duration = Duration::from_secs(5);

    const fn spent(again: u64) -> Result<(), Spent> {
        Err(Spent {
            again: millis(again),
        })
    }

    #[test]
    fn a_budget_refills_with_time() {
        let mut budgets = Budgets::default();
        for _ in 0..8 {
            assert_eq!(budgets.take(1, PACE, START), Ok(()));
        }
        assert_eq!(budgets.take(1, PACE, START), spent(250));
        assert_eq!(budgets.take(1, PACE, START + millis(249)), spent(1));
        assert_eq!(budgets.take(2, PACE, START), Ok(()), "another's");
        // It got nothing for those, so they cost it nothing.
        assert_eq!(budgets.take(1, PACE, START + millis(250)), Ok(()));
        assert_eq!(budgets.take(1, PACE, START + millis(250)), spent(250));
        assert!(budgets.has(&1) && !budgets.has(&3));
        budgets.forget(START + millis(2_249));
        assert_eq!((budgets.len(), budgets.is_empty()), (1, false));
        budgets.forget(START + millis(2_250));
        assert_eq!((budgets.len(), budgets.is_empty()), (0, true));
    }

    //= docs/apps.md#limit-how-often-each-may-ask
    //# Each may ask `times` at once.
    #[test]
    fn as_many_go_at_once_as_in_all_of_the_time() {
        for (times, per) in [(1, 1), (3, 1_000), (7, 60_000)] {
            let pace = Pace::of(times.try_into().unwrap(), millis(per));
            assert!(pace.at_once() >= u128::from(times), "{times} in {per}");
        }
        let mut budgets = Budgets::default();
        let pace = Pace::of(3.try_into().unwrap(), millis(1_000));
        let takes = [(); 4].map(|()| budgets.take(1, pace, START).is_ok());
        assert_eq!(takes, [true, true, true, false]);
        // More than one can tell apart are as many as there are.
        let fine = Pace::of(u32::MAX.try_into().unwrap(), millis(1));
        assert_eq!(budgets.take(2, fine, START), Ok(()));
    }

    #[test]
    fn what_was_used_is_owed_until_the_budget_refills() {
        let mut budgets = Budgets::default();
        let most = Allowance::new(100.try_into().unwrap(), millis(1_000));
        budgets.owe(1, (most, 0), START);
        assert!(budgets.is_empty(), "nothing used");
        budgets.owe(1, (most, 99), START);
        assert_eq!(budgets.left(&1, most, START), Ok(()));
        // More than is left: the rest is owed.
        budgets.owe(1, (most, 51), START);
        let again = |now| budgets.left(&1, most, now).map_err(Spent::again);
        let bit = Duration::from_nanos(1);
        assert_eq!(again(START), Err(millis(500) + bit));
        assert_eq!(again(START + millis(500)), Err(bit));
        assert_eq!(again(START + millis(500) + bit), Ok(()));
        assert_eq!(budgets.left(&2, most, START), Ok(()), "another's");
        // It is full by then, and not more than that.
        let rested = START + millis(5_000);
        budgets.owe(1, (most, 100), rested);
        assert!(budgets.left(&1, most, rested).is_err());
        assert!(budgets.left(&1, most, rested + bit).is_ok());
        // However little that is, it is something.
        budgets.owe(
            3,
            (Allowance::new(u64::MAX.try_into().unwrap(), bit), 1),
            START,
        );
        assert!(budgets.has(&3));
        budgets.owe(
            3,
            (Allowance::new(1.try_into().unwrap(), START), u64::MAX),
            START,
        );
        assert!(budgets.left(&3, most, START).is_err());
    }

    #[test]
    fn a_full_table_notes_no_more_who_owe() {
        let mut budgets = Budgets::default();
        let most = Allowance::new(1.try_into().unwrap(), millis(1_000));
        for whom in 0..=MOST {
            budgets.owe(whom, (most, 1), START);
        }
        assert_eq!((budgets.len(), budgets.has(&MOST)), (MOST, false));
        budgets.owe(0, (most, 1), START);
        assert!(budgets.left(&0, most, START + millis(1_000)).is_err());
    }

    //= docs/protection.md#who-asks-too-often
    //# The node counts for 16,384 senders at once, and remembers the last 256
    //# who did too much, until it stops.
    #[test]
    fn a_crowd_takes_no_more_room() {
        let mut budgets = Budgets::default();
        // Each has its whole budget again a second later, to the moment, but
        // for one that has it sooner.
        budgets.take(MOST - 1, PACE, START).unwrap();
        for whom in 0..MOST - 1 {
            for _ in 0..4 {
                budgets.take(whom, PACE, START).unwrap();
            }
        }
        for _ in 0..9 {
            assert_eq!(budgets.take(MOST, PACE, START), Ok(()), "it is let be");
        }
        assert_eq!(budgets.full.len(), 16_384);
        let known = (0..8).map(|_| budgets.take(0, PACE, START));
        assert_eq!(known.last(), Some(spent(250)), "one that is known");

        // One rests by now, but it is only just that it was searched.
        budgets.take(MOST, PACE, START + millis(999)).unwrap();
        assert!(!budgets.full.contains_key(&MOST));
        assert_eq!(budgets.full.len(), 16_384);
        budgets.take(MOST, PACE, START + millis(1_000)).unwrap();
        assert_eq!(budgets.full.len(), 2, "those who rest are forgotten");
    }
}
