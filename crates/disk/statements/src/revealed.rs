//! The spaces whose statements are noted with their values for a while.

use std::collections::BTreeMap;
use std::time::Duration;

use parking_lot::RwLock;

/// Until when the values of each space are noted, on a clock that only goes
/// on, whose reading whoever asks tells. It is known to no other
/// node, and is gone when the node stops.
#[derive(Debug, Default)]
pub(crate) struct Revealed(RwLock<BTreeMap<u64, Duration>>);

impl Revealed {
    /// The longest that values are noted until somebody asks for it again.
    pub(crate) const MOST: Duration = Duration::from_secs(3_600);

    /// Those of `space` are noted for as long as `lasting` from `now` on, or
    /// for [`Self::MOST`], and no longer: how long that is.
    pub(crate) fn reveal(&self, space: u64, lasting: Duration, now: Duration) -> Duration {
        let lasting = lasting.min(Self::MOST);
        let mut spaces = self.0.write();
        spaces.retain(|other, until| *other != space && *until > now);
        if let Some(until) = now.checked_add(lasting).filter(|until| *until > now) {
            let _none = spaces.insert(space, until);
        }
        lasting
    }

    /// Until when those of `space` are noted, if somebody asked for them: it
    /// may be over.
    pub(crate) fn until(&self, space: u64) -> Option<Duration> {
        self.0.read().get(&space).copied()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Revealed;

    //= docs/queries.md#see-the-values-for-a-while
    //# a controller has every node keep them for up to an hour
    #[test]
    fn values_are_noted_for_a_while_of_the_space_it_was_asked_for() {
        let revealed = Revealed::default();
        let (now, minute) = (Duration::from_secs(7), Duration::from_mins(1));
        assert_eq!(revealed.until(1), None);
        assert_eq!(revealed.reveal(1, minute, now), minute);
        assert_eq!(revealed.reveal(2, minute * 61, now), minute * 60, "an hour");
        assert_eq!(revealed.until(1), Some(now + minute));
        assert_eq!(revealed.until(2), Some(now + minute * 60));
        assert_eq!(revealed.until(3), None);
        assert_eq!(revealed.reveal(2, Duration::ZERO, now), Duration::ZERO);
        assert_eq!(revealed.until(2), None);
        assert_eq!(revealed.until(1), Some(now + minute));
        let _long = revealed.reveal(3, minute, now + minute);
        assert_eq!(revealed.until(1), None, "what is over is forgotten");
    }
}
