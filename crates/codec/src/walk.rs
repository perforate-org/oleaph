//! Walking keys in order, from the first to the last or back.

use std::ops::Bound;

use crate::{DecodeError, Reader};

/// Which way a walk of keys goes.
///
/// A walk keeps its place among things in a row, such as the children of a
/// tree's node, as a cursor: how many of them lie before it.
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
    /// The other way.
    #[must_use]
    pub const fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }

    /// Where a walk of `len` things starts.
    #[must_use]
    pub const fn start(self, len: usize) -> usize {
        match self {
            Self::Ascending => 0,
            Self::Descending => len,
        }
    }

    /// The index of the thing a walk at `cursor` comes to next: past them
    /// all, or `None`, when it came to its end.
    #[must_use]
    pub const fn next(self, cursor: usize) -> Option<usize> {
        match self {
            Self::Ascending => Some(cursor),
            Self::Descending => cursor.checked_sub(1),
        }
    }

    /// Where a walk is after the thing at `index`.
    #[must_use]
    pub const fn after(self, index: usize) -> usize {
        match self {
            Self::Ascending => index.saturating_add(1),
            Self::Descending => index,
        }
    }

    /// The bound a walk between `start` and `end` comes to first, and the
    /// one it ends at.
    #[must_use]
    pub const fn ends<T: Copy>(self, start: Bound<T>, end: Bound<T>) -> (Bound<T>, Bound<T>) {
        match self {
            Self::Ascending => (start, end),
            Self::Descending => (end, start),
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
        self.reversed().is_past(key, bound)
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

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use super::Order::{self, Ascending, Descending};
    use crate::{DecodeError, Reader};

    /// The indices a walk of `len` things comes to.
    fn walked(order: Order, len: usize) -> Vec<usize> {
        let mut cursor = order.start(len);
        let mut walked = Vec::new();
        while let Some(index) = order.next(cursor).filter(|index| *index < len) {
            walked.push(index);
            cursor = order.after(index);
        }
        walked
    }

    #[test]
    fn a_walk_comes_to_each_thing_once() {
        assert_eq!(walked(Ascending, 3), [0, 1, 2]);
        assert_eq!(walked(Descending, 3), [2, 1, 0]);
        assert!(walked(Descending, 0).is_empty());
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
            assert_eq!(order.reversed().reversed(), order);
            assert_ne!(order.reversed(), order);
        }
        let other = Order::decode(&mut Reader::new(&[2]));
        assert_eq!(other, Err(DecodeError::Tag(2)));
    }
}
