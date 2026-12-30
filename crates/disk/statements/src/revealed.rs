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

    /// Whether those of `space` are noted `now`.
    pub(crate) fn has(&self, space: u64, now: Duration) -> bool {
        self.0.read().get(&space).is_some_and(|until| *until > now)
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
        assert!(!revealed.has(1, now));
        assert_eq!(revealed.reveal(1, minute, now), minute);
        assert_eq!(revealed.reveal(2, minute * 61, now), minute * 60, "an hour");
        for (space, lasting) in [(1, minute), (2, minute * 60)] {
            assert!(revealed.has(space, now));
            let over = now + lasting;
            let before = over.saturating_sub(Duration::from_nanos(1));
            assert!(revealed.has(space, before));
            assert!(!revealed.has(space, over), "it is over");
        }
        assert!(!revealed.has(3, now));
        assert_eq!(revealed.reveal(2, Duration::ZERO, now), Duration::ZERO);
        assert!(!revealed.has(2, now));
        assert!(revealed.has(1, now));
        let _long = revealed.reveal(3, minute, now + minute);
        assert!(!revealed.has(1, now), "what is over is forgotten");
    }
}
