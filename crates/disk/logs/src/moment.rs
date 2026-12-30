//! Moments, and the hours that files are named by.

use std::time::SystemTime;

/// How long an hour is, in milliseconds.
const HOUR: u64 = 60 * 60 * 1000;

/// A moment, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment(u64);

impl Moment {
    /// The moment `millis` after the Unix epoch.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The moment it is.
    #[must_use]
    pub fn now() -> Self {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let millis = since.unwrap_or_default().as_millis();
        Self(u64::try_from(millis).unwrap_or(u64::MAX))
    }

    /// How many milliseconds after the Unix epoch it is.
    #[must_use]
    pub const fn millis(self) -> u64 {
        self.0
    }

    /// The moment `millis` before it.
    #[must_use]
    pub const fn before(self, millis: u64) -> Self {
        Self(self.0.saturating_sub(millis))
    }

    /// The moment `millis` after it.
    #[must_use]
    pub const fn after(self, millis: u64) -> Self {
        Self(self.0.saturating_add(millis))
    }

    /// The hour it lies in.
    pub(crate) fn hour(self) -> Hour {
        Hour(self.0.checked_div(HOUR).unwrap_or_default())
    }
}

/// An hour, counted from the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Hour(u64);

impl Hour {
    pub(crate) const fn new(count: u64) -> Self {
        Self(count)
    }

    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Hour, Moment};

    #[test]
    fn an_hour_ends_where_the_next_begins() {
        for (millis, hour) in [(0, 0), (3_599_999, 0), (3_600_000, 1), (7_200_001, 2)] {
            assert_eq!(
                Moment::from_millis(millis).hour(),
                Hour::new(hour),
                "{millis}"
            );
        }
        assert_eq!(Hour::new(7).get(), 7);
    }

    #[test]
    fn moments_go_no_further_than_time_does() {
        let at = Moment::from_millis(10);
        assert_eq!((at.before(3).millis(), at.after(3).millis()), (7, 13));
        assert_eq!(
            (at.before(11).millis(), at.after(u64::MAX).millis()),
            (0, u64::MAX)
        );
    }
}
