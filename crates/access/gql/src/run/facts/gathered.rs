//! Rows that a step finds, as long as there is room for them.

pub(crate) mod weight;

use std::mem;

use oleaph_shares::{Full, Lease};

use crate::run::facts::gathered::weight::Weigh;

/// The most rows a query may have at once.
pub(crate) const MOST_ROWS: usize = 1 << 20;

/// Whether a query may have `rows` rows at once.
pub(crate) const fn is_within_bounds(rows: usize) -> bool {
    rows <= MOST_ROWS
}

/// Why rows were not added to others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Excess {
    /// They are more than one query may have.
    TooMany,
    /// There is no room for them.
    Crowded,
}

impl From<Full> for Excess {
    fn from(_: Full) -> Self {
        Self::Crowded
    }
}

/// Rows, or what is to become some, that a step found so far: no more than a
/// query may have, and than there is room for.
#[derive(Debug)]
pub(crate) struct Gathered<T> {
    rows: Vec<T>,
    lease: Lease,
}

impl<T: Weigh> Gathered<T> {
    /// None yet, which `lease` is to count.
    pub(crate) const fn of(lease: Lease) -> Self {
        Self {
            rows: Vec::new(),
            lease,
        }
    }

    /// Adds `rows`, as long as there is room for them.
    pub(crate) fn add(&mut self, rows: impl IntoIterator<Item = T>) -> Result<(), Excess> {
        rows.into_iter().try_for_each(|row| self.push(row))
    }

    /// Adds `row`, if there is room for it.
    pub(crate) fn push(&mut self, row: T) -> Result<(), Excess> {
        self.lease.add(row.weight_after(self.rows.last()))?;
        self.rows.push(row);
        if is_within_bounds(self.rows.len()) {
            Ok(())
        } else {
            Err(Excess::TooMany)
        }
    }

    /// How many there are.
    pub(crate) const fn len(&self) -> usize {
        self.rows.len()
    }

    /// The last of them.
    pub(crate) fn last_mut(&mut self) -> Option<&mut T> {
        self.rows.last_mut()
    }

    /// Them, for whoever counts them from here on.
    pub(crate) fn done(self) -> Vec<T> {
        self.rows
    }

    /// Those there are, which it has no longer.
    pub(crate) fn take(&mut self) -> Vec<T> {
        let _less = self.lease.hold(0);
        mem::take(&mut self.rows)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shares::Room;

    use super::{Excess, Gathered, Weigh};

    /// So many bytes at a time are taken.
    const PIECE: usize = 65_536;

    /// Something of so many bytes.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Heavy(usize);

    impl Weigh for Heavy {
        fn weight(&self) -> usize {
            self.0
        }
    }

    #[test]
    fn rows_are_gathered_as_long_as_there_is_room() {
        let room = Room::for_most(PIECE);
        let mut rows = Gathered::of(room.keep());
        assert_eq!(rows.add([Heavy(PIECE - 1), Heavy(1)]), Ok(()));
        assert_eq!([rows.len(), room.taken()], [2, PIECE]);
        assert_eq!(rows.push(Heavy(PIECE)), Err(Excess::Crowded));
        assert_eq!(rows.last_mut(), Some(&mut Heavy(1)));
        assert_eq!(rows.take(), [Heavy(PIECE - 1), Heavy(1)]);
        assert_eq!([rows.len(), room.taken()], [0, 0]);
        assert_eq!(rows.push(Heavy(PIECE)), Ok(()));
        assert_eq!(rows.done(), [Heavy(PIECE)]);
        assert_eq!(room.taken(), 0);
        let mut many = Gathered::of(room.keep());
        let most = 1 << 20;
        assert_eq!(many.add((0..most).map(|_| Heavy(0))), Ok(()));
        assert_eq!(many.push(Heavy(0)), Err(Excess::TooMany));
    }
}
