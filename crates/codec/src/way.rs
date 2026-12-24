//! Which way a run of keys is gone through.

use std::cmp::Ordering;
use std::ops::Bound;

/// From the first key of a run to the last, or from the last to the first.
///
/// ```
/// use oleaph_codec::Way;
///
/// let places = std::iter::successors(Way::Down.first(3), |place| Way::Down.after(*place));
/// assert!(places.eq([2, 1, 0]));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "a line has two ways")]
pub enum Way {
    /// The keys ascend.
    Up,
    /// They descend.
    Down,
}

impl Way {
    /// The other way.
    #[must_use]
    pub const fn back(self) -> Self {
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Where to begin and where to end, between `lower` and `upper`.
    pub const fn ends<T>(self, lower: T, upper: T) -> (T, T) {
        match self {
            Self::Up => (lower, upper),
            Self::Down => (upper, lower),
        }
    }

    /// The first place to go to of `many`, which are counted from zero.
    #[must_use]
    pub const fn first(self, many: usize) -> Option<usize> {
        match (self, many.checked_sub(1)) {
            (_, None) => None,
            (Self::Up, Some(_)) => Some(0),
            (Self::Down, last) => last,
        }
    }

    /// The place to go to after `place`, whether there is one or not when
    /// they ascend.
    #[must_use]
    pub const fn after(self, place: usize) -> Option<usize> {
        match self {
            Self::Up => place.checked_add(1),
            Self::Down => place.checked_sub(1),
        }
    }

    /// Whether what lies in `order` to another comes before it, is it or
    /// comes after it.
    #[must_use]
    pub const fn order(self, order: Ordering) -> Ordering {
        match self {
            Self::Up => order,
            Self::Down => order.reverse(),
        }
    }

    /// Whether `key` comes after the last there is before `end`.
    #[must_use]
    pub fn is_past(self, key: &[u8], end: Bound<&[u8]>) -> bool {
        match end {
            Bound::Included(end) => self.order(key.cmp(end)).is_gt(),
            Bound::Excluded(end) => self.order(key.cmp(end)).is_ge(),
            Bound::Unbounded => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use super::Way;

    #[test]
    fn a_way_goes_through_every_place_once() {
        for many in 0..4 {
            let places = |way: Way| {
                let places = std::iter::successors(way.first(many), |place| way.after(*place));
                places.take_while(|place| *place < many).collect::<Vec<_>>()
            };
            assert!(places(Way::Up).into_iter().eq(0..many));
            assert!(places(Way::Down).into_iter().eq((0..many).rev()));
        }
    }

    #[test]
    fn a_key_is_past_an_end_on_its_far_side() {
        let is_past = |way: Way, end: fn(&'static [u8]) -> Bound<&'static [u8]>| {
            [b"a", b"b", b"c"].map(|key| way.is_past(key, end(b"b")))
        };
        assert_eq!(is_past(Way::Up, Bound::Included), [false, false, true]);
        assert_eq!(is_past(Way::Up, Bound::Excluded), [false, true, true]);
        assert_eq!(is_past(Way::Down, Bound::Included), [true, false, false]);
        assert_eq!(is_past(Way::Down, Bound::Excluded), [true, true, false]);
        assert_eq!(is_past(Way::Down, |_| Bound::Unbounded), [false; 3]);
        assert_eq!(Way::Down.ends(1, 2), (2, 1));
        assert_eq!(Way::Up.ends(1, 2), (1, 2));
        assert_eq!([Way::Up, Way::Down].map(Way::back), [Way::Down, Way::Up]);
    }
}
