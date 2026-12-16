//! What a committee counts by: epochs, the turns of a shard's
//! committees; heights, the commands it decided together; the ranks of
//! a round's leaders; the time clocks tell, by which blocks are dated;
//! and views, the rounds of the chain a checkpoint names.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A round of a chain of blocks, as a checkpoint names the last one it
/// holds.
///
/// View 0 is the genesis block's: nobody proposes in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct View(u64);

impl View {
    /// The genesis block's view.
    pub const GENESIS: Self = Self(0);

    /// Wraps a raw view number.
    #[must_use]
    pub const fn new(view: u64) -> Self {
        Self(view)
    }

    /// The raw view number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The view after this one. The last view has none: a shard would
    /// need to run for longer than the universe has existed to reach it.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }

    /// Whether `self` comes right after `before`.
    #[must_use]
    pub const fn follows(self, before: Self) -> bool {
        matches!(before.next(), Some(next) if next.0 == self.0)
    }
}

impl fmt::Display for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

/// One of a shard's committees in turn: the first, the charter's, is
/// epoch 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Epoch(u64);

impl Epoch {
    /// The charter's committee's.
    pub const FIRST: Self = Self(0);

    /// Epoch `epoch`.
    #[must_use]
    pub const fn new(epoch: u64) -> Self {
        Self(epoch)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The epoch after it, if there is one.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Epoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "epoch {}", self.0)
    }
}

/// A moment, in nanoseconds since the Unix epoch, as clocks tell it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(u64);

impl Time {
    /// The Unix epoch: the time of the genesis block.
    pub const ZERO: Self = Self(0);

    /// `nanos` nanoseconds after the Unix epoch.
    #[must_use]
    pub const fn new(nanos: u64) -> Self {
        Self(nanos)
    }

    /// The time `system` tells, or the epoch for one before it; one
    /// beyond the year 2554 counts as the last there is.
    #[must_use]
    pub fn of(system: SystemTime) -> Self {
        let since = system.duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(u64::try_from(since.as_nanos()).unwrap_or(u64::MAX))
    }

    /// The nanoseconds since the Unix epoch.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The time `after` later, or the last there is.
    #[must_use]
    pub fn after(self, after: Duration) -> Self {
        let nanos = u64::try_from(after.as_nanos()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(nanos))
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ns after the epoch", self.0)
    }
}

/// A leader's place in a round's order, the first [`Rank::TOP`]: the
/// slots of a round are decided in the order of their ranks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank(u8);

impl Rank {
    /// The first leader of a round.
    pub const TOP: Self = Self(0);

    /// How many leaders a round has at most.
    pub const COUNT: u8 = 6;

    /// The rank `rank`, or `None` past the last.
    #[must_use]
    pub const fn new(rank: u8) -> Option<Self> {
        if rank < Self::COUNT {
            Some(Self(rank))
        } else {
            None
        }
    }

    /// Its place, from 0.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// The rank after it, or `None` after the last.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        Self::new(self.0.saturating_add(1))
    }

    /// The ranks, from the top.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).map(Self)
    }
}

/// How many blocks a shard has decided.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Height(u64);

impl Height {
    /// No block decided yet.
    pub const ZERO: Self = Self(0);

    /// The height `height`.
    #[must_use]
    pub const fn new(height: u64) -> Self {
        Self(height)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The height one more block makes, unless there is none.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Height {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "height {}", self.0)
    }
}

/// How long a member waits for the leaders of a round before it goes
/// on without them, the first time.
///
/// It should be long enough for a block to cross the network, so that
/// a live leader is seldom passed over. A leader that keeps silent, or
/// sends late, costs this much; a shorter one suits a committee whose
/// members are close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace(Duration);

impl Pace {
    /// Two hundred milliseconds: a round trip across a continent, and
    /// some.
    pub const DEFAULT: Self = Self(Duration::from_millis(200));

    /// A wait of `rank` for a round's leaders.
    #[must_use]
    pub const fn new(rank: Duration) -> Self {
        Self(rank)
    }

    /// How long the wait is.
    #[must_use]
    pub const fn rank(self) -> Duration {
        self.0
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{Height, Pace, Time, View};

    #[test]
    fn a_pace_is_the_wait_it_was_given() {
        let wait = Duration::from_millis(30);
        assert_eq!(Pace::new(wait).rank(), wait);
        assert_eq!(Pace::default().rank(), Duration::from_millis(200));
    }

    #[test]
    fn heights_count_up_to_the_last() {
        assert_eq!(Height::ZERO, Height::new(0));
        assert_eq!(Height::new(3).get(), 3);
        assert_eq!(Height::new(3).next(), Some(Height::new(4)));
        assert_eq!(Height::new(u64::MAX).next(), None, "the last");
        assert_eq!(Height::new(3).to_string(), "height 3");
        assert!(Height::new(3) < Height::new(4));
    }

    #[test]
    fn time_counts_nanoseconds_from_the_epoch_and_saturates() {
        let second = Duration::from_secs(1);
        assert_eq!(
            Time::of(UNIX_EPOCH + second),
            Time::new(1_000_000_000),
            "of"
        );
        assert_eq!(
            Time::of(UNIX_EPOCH - second),
            Time::ZERO,
            "before the epoch"
        );
        assert_eq!(Time::new(5).after(second).get(), 1_000_000_005, "after");
        assert_eq!(
            Time::new(u64::MAX - 1).after(second),
            Time::new(u64::MAX),
            "the last"
        );
        assert_eq!(Time::new(5).to_string(), "5 ns after the epoch", "display");
    }

    #[test]
    fn views_count_up_to_the_last() {
        assert_eq!(View::GENESIS.next(), Some(View::new(1)), "first");
        assert_eq!(View::new(u64::MAX).next(), None, "last");
        assert!(View::new(4).follows(View::new(3)), "next");
        assert!(!View::new(5).follows(View::new(3)), "skips one");
        assert!(!View::new(3).follows(View::new(3)), "same");
        assert!(!View::new(0).follows(View::new(u64::MAX)), "no wrap");
        assert_eq!(View::new(7).to_string(), "v7", "display");
        assert_eq!(View::new(7).get(), 7, "raw");
    }
}

#[cfg(kani)]
mod proofs {
    use super::View;

    /// A view follows exactly the one before it, and the last view has
    /// no successor to wrap around to.
    #[kani::proof]
    fn follows_is_one_step() {
        let before = View::new(kani::any());
        let after = View::new(kani::any());
        let one_step = before.get().checked_add(1) == Some(after.get());
        assert_eq!(after.follows(before), one_step, "one step");
        assert_eq!(
            before.next().map(View::get),
            before.get().checked_add(1),
            "next"
        );
    }
}
