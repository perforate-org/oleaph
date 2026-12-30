//! Which of the states its heights made a member's headers say it applied
//! until the next: the first of each window of the ledger's time, which is
//! the same for every member.

use std::time::Duration;

use crate::view::Time;

/// Whether a member pins the state a height made: says in its headers,
/// until the next it pins, that it applied that ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attesting {
    /// It does: the first height of its window.
    Now,
    /// It does not: a height before in the same window was pinned.
    Later,
}

impl Attesting {
    /// How long a window of the ledger's time is: a committee under load
    /// pins one height in each.
    pub const WINDOW: Duration = Duration::from_millis(50);

    /// Whether a member pins the state a height made at `time`, after
    /// the one before it made at `prior`, zero for none: when the two fall
    /// in different windows, or none came before.
    #[must_use]
    pub fn after(prior: Time, time: Time) -> Self {
        let window = u64::try_from(Self::WINDOW.as_nanos()).unwrap_or(u64::MAX);
        let alike = prior.get().checked_div(window) == time.get().checked_div(window);
        if alike && prior != Time::ZERO {
            Self::Later
        } else {
            Self::Now
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Attesting;
    use crate::view::Time;

    #[test]
    fn the_first_height_of_each_window_is_pinned() {
        let ms = |ms: u64| Time::new(ms * 1_000_000);
        assert_eq!(
            Attesting::after(ms(1), ms(49)),
            Attesting::Later,
            "the same window"
        );
        assert_eq!(
            Attesting::after(Time::ZERO, ms(1)),
            Attesting::Now,
            "the first"
        );
        assert_eq!(Attesting::after(ms(49), ms(50)), Attesting::Now, "the next");
        assert_eq!(
            Attesting::after(ms(10), ms(170)),
            Attesting::Now,
            "windows apart"
        );
        assert_eq!(
            Attesting::after(ms(100), ms(100)),
            Attesting::Later,
            "the same time"
        );
    }
}
