//! Walking keys in order, from the first to the last or back.

use std::ops::Bound;

use crate::{DecodeError, Reader};

/// Which way a walk of keys goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[expect(clippy::exhaustive_enums, reason = "there is no third way")]
pub enum Order {
    /// In key order.
    #[default]
    Ascending,
    /// Against it, the last key first.
    Descending,
}

const ASCENDING: u8 = 0;
const DESCENDING: u8 = 1;

impl Order {
    /// The bound a walk between `start` and `end` comes to first, and the
    /// one it ends at.
    #[must_use]
    pub const fn ends<T: Copy>(self, start: Bound<T>, end: Bound<T>) -> (Bound<T>, Bound<T>) {
        match self {
            Self::Ascending => (start, end),
            Self::Descending => (end, start),
        }
    }

    /// The next of `items`, which are in key order, that a walk comes to.
    pub fn take<T>(self, items: &mut impl DoubleEndedIterator<Item = T>) -> Option<T> {
        match self {
            Self::Ascending => items.next(),
            Self::Descending => items.next_back(),
        }
    }

    /// Whether a walk that ends at `bound` has passed it at `key`.
    #[must_use]
    pub fn is_past(self, key: &[u8], bound: Bound<&[u8]>) -> bool {
        match (self, bound) {
            (_, Bound::Unbounded) => false,
            (Self::Ascending, Bound::Included(end)) => key > end,
            (Self::Ascending, Bound::Excluded(end)) => key >= end,
            (Self::Descending, Bound::Included(start)) => key < start,
            (Self::Descending, Bound::Excluded(start)) => key <= start,
        }
    }

    /// Whether a walk that starts at `bound` has not reached it at `key`.
    #[must_use]
    pub fn is_ahead(self, key: &[u8], bound: Bound<&[u8]>) -> bool {
        let back = match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        };
        back.is_past(key, bound)
    }

    /// Writes it as one byte.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Ascending => ASCENDING,
            Self::Descending => DESCENDING,
        });
    }

    /// Reads what [`Order::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when nothing is left, and
    /// [`DecodeError::Tag`] for another byte.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ASCENDING => Ok(Self::Ascending),
            DESCENDING => Ok(Self::Descending),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The place of a walk among things in a row, such as the children of a
/// tree's node: between two of them, or at an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    order: Order,
    /// How many of them lie before it.
    before: usize,
}

impl Cursor {
    /// The place with `before` of them before it, whichever way the walk
    /// goes.
    #[must_use]
    pub const fn at(order: Order, before: usize) -> Self {
        Self { order, before }
    }

    /// Where a walk of `len` things starts.
    #[must_use]
    pub const fn start(order: Order, len: usize) -> Self {
        match order {
            Order::Ascending => Self::at(order, 0),
            Order::Descending => Self::at(order, len),
        }
    }

    /// Where a walk is past the thing at `index`.
    #[must_use]
    pub const fn past(order: Order, index: usize) -> Self {
        match order {
            Order::Ascending => Self::at(order, index.saturating_add(1)),
            Order::Descending => Self::at(order, index),
        }
    }

    /// The index of the next of the `len` things, and a step past it:
    /// `None` when the walk came to its end.
    pub fn next(&mut self, len: usize) -> Option<usize> {
        let index = match self.order {
            Order::Ascending => Some(self.before),
            Order::Descending => self.before.checked_sub(1),
        };
        let index = index.filter(|index| *index < len)?;
        *self = Self::past(self.order, index);
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use super::Cursor;
    use super::Order::{self, Ascending, Descending};
    use crate::{DecodeError, Reader};

    /// The indices a walk of `len` things comes to from `cursor`.
    fn walked(mut cursor: Cursor, len: usize) -> Vec<usize> {
        // One more than there are, so that a walk that never ends is seen as one.
        let steps = std::iter::from_fn(|| cursor.next(len));
        steps.take(len.saturating_add(1)).collect()
    }

    #[test]
    fn a_walk_takes_from_the_end_it_starts_at() {
        let mut items = [1, 2, 3].into_iter();
        assert_eq!(Descending.take(&mut items), Some(3));
        assert_eq!(Ascending.take(&mut items), Some(1));
        assert_eq!(items.as_slice(), [2]);
    }

    #[test]
    fn a_walk_comes_to_each_thing_once() {
        assert_eq!(walked(Cursor::start(Ascending, 3), 3), [0, 1, 2]);
        assert_eq!(walked(Cursor::start(Descending, 3), 3), [2, 1, 0]);
        assert!(walked(Cursor::start(Descending, 0), 0).is_empty());
    }

    #[test]
    fn a_walk_goes_on_from_a_place() {
        assert_eq!(walked(Cursor::at(Ascending, 1), 3), [1, 2]);
        assert_eq!(walked(Cursor::at(Descending, 1), 3), [0]);
        assert_eq!(walked(Cursor::past(Ascending, 1), 3), [2]);
        assert_eq!(walked(Cursor::past(Descending, 1), 3), [0]);
    }

    #[test]
    fn a_walk_starts_and_ends_at_its_bounds() {
        let inside = |order: Order, start, end| {
            let (first, last) = order.ends(start, end);
            [b"a", b"b", b"c"].map(|key| !order.is_ahead(key, first) && !order.is_past(key, last))
        };
        let (a, c): (&[u8], &[u8]) = (b"a", b"c");
        for order in [Ascending, Descending] {
            let within = inside(order, Bound::Included(a), Bound::Excluded(c));
            assert_eq!(within, [true, true, false]);
            let after = inside(order, Bound::Excluded(a), Bound::Included(c));
            assert_eq!(after, [false, true, true]);
            assert_eq!(inside(order, Bound::Unbounded, Bound::Unbounded), [true; 3]);
        }
    }

    #[test]
    fn an_order_reads_back_as_it_was_written() {
        for order in [Ascending, Descending] {
            let mut bytes = Vec::new();
            order.encode(&mut bytes);
            assert_eq!(Order::decode(&mut Reader::new(&bytes)), Ok(order));
        }
        let other = Order::decode(&mut Reader::new(&[2]));
        assert_eq!(other, Err(DecodeError::Tag(2)));
    }
}
