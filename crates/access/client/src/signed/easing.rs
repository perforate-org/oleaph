//! How long a client waits before it asks a committee again.

use std::time::Duration;

use super::STATUS_PAUSE;

/// The first of the pauses: members apply a height within some milliseconds
/// of each other, so one that was behind the others mostly is not any more.
const FIRST: Duration = Duration::from_millis(8);

/// How many pauses are shorter than a [`STATUS_PAUSE`]; they take about as
/// long as one of those altogether.
pub(crate) const SHORT: u8 = 5;

/// The pauses between the times a client asks the same again, each twice as
/// long as the one before, up to a [`STATUS_PAUSE`].
#[derive(Debug, Default)]
pub(crate) struct Easing {
    /// How many it made.
    made: u8,
}

impl Easing {
    /// The next pause.
    pub(crate) fn next(&mut self) -> Duration {
        let made = self.made;
        self.made = made.saturating_add(1);
        let times = 2_u32.saturating_pow(u32::from(made));
        FIRST.saturating_mul(times).min(STATUS_PAUSE)
    }
}

#[cfg(test)]
mod tests {
    use super::{Easing, SHORT, STATUS_PAUSE};

    #[test]
    fn pauses_double_up_to_the_longest() {
        let mut easing = Easing::default();
        let short = (0..SHORT).map(|_| easing.next().as_millis());
        assert_eq!(short.collect::<Vec<_>>(), [8, 16, 32, 64, 128]);
        assert_eq!([easing.next(), easing.next()], [STATUS_PAUSE; 2]);
    }
}
