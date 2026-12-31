//! Where an entry sits in the log, its term and its index, and when a
//! replica's clock says something happened.

use std::fmt;

/// A point in time, in milliseconds from any origin the driver picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Time(u64);

impl Time {
    /// `millis` milliseconds after the origin.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// Milliseconds after the origin.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub(crate) const fn after(self, millis: u64) -> Self {
        Self(self.0.saturating_add(millis))
    }

    /// How many milliseconds it is after `earlier`, none if it is before.
    pub(crate) const fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

/// A term: the stretch of time one election starts, with at most one
/// leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Term(u64);

impl Term {
    /// The term before any election.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw term.
    #[must_use]
    pub const fn new(term: u64) -> Self {
        Self(term)
    }

    /// The raw term.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The term after this one, or `None` past the last.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

impl fmt::Display for Term {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

/// How many times a replica may have lost what it held, or dropped it: what
/// it acknowledged, and asked for, in an earlier one counts for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Incarnation(u64);

impl Incarnation {
    /// Wraps a raw incarnation.
    #[must_use]
    pub const fn new(incarnation: u64) -> Self {
        Self(incarnation)
    }

    /// The raw incarnation.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The incarnation after this one; the last stays the last.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The incarnation a replica in this one goes on in once its disk lost
    /// something: not the next, which a leader may have named it already.
    #[must_use]
    pub const fn unnamed(self) -> Self {
        self.next().next()
    }
}

/// The index of an entry in the log, counted from 1; index 0 stands
/// before the first entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Index(u64);

impl Index {
    /// Before the first entry.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw index.
    #[must_use]
    pub const fn new(index: u64) -> Self {
        Self(index)
    }

    /// The raw index.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The index after this one, or `None` past the last.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }

    /// The index before this one; index 0 for index 0.
    #[must_use]
    pub const fn prev(self) -> Self {
        Self(self.0.saturating_sub(1))
    }

    /// The index `count` entries after this one, or `None` past the last.
    #[must_use]
    pub fn plus(self, count: usize) -> Option<Self> {
        let count = u64::try_from(count).ok()?;
        self.0.checked_add(count).map(Self)
    }

    /// How many entries lie after `from` up to and including this index.
    #[must_use]
    pub fn since(self, from: Self) -> usize {
        usize::try_from(self.0.saturating_sub(from.0)).unwrap_or(usize::MAX)
    }
}

impl fmt::Display for Index {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// An entry's place: its index and the term of the leader that appended
/// it. Two logs that hold an entry at the same position agree on every
/// entry up to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Position {
    index: Index,
    term: Term,
}

impl Position {
    /// Before the first entry.
    pub const ORIGIN: Self = Self {
        index: Index::ZERO,
        term: Term::ZERO,
    };

    /// The entry at `index`, appended in `term`.
    #[must_use]
    pub const fn new(index: Index, term: Term) -> Self {
        Self { index, term }
    }

    /// Its index.
    #[must_use]
    pub const fn index(self) -> Index {
        self.index
    }

    /// Its term.
    #[must_use]
    pub const fn term(self) -> Term {
        self.term
    }

    /// Whether a log that ends here is at least as up to date as one that
    /// ends at `other`: a later last term, or the same and at least as
    /// long.
    #[must_use]
    pub fn covers(self, other: Self) -> bool {
        (self.term, self.index) >= (other.term, other.index)
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.index, self.term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_term_covers_a_longer_log() {
        let long = Position::new(Index::new(9), Term::new(1));
        let late = Position::new(Index::new(1), Term::new(2));
        assert!(late.covers(long), "a later last term wins");
        assert!(
            !long.covers(late),
            "a longer log of an earlier term does not"
        );
        assert!(long.covers(long), "a log covers itself");
        assert!(
            Position::new(Index::new(3), Term::new(1))
                .covers(Position::new(Index::new(2), Term::new(1))),
            "the same term, longer"
        );
    }

    #[test]
    fn indices_count_and_stop_at_the_ends() {
        assert_eq!(
            Index::new(5).since(Index::new(2)),
            3,
            "three entries after #2 up to #5"
        );
        assert_eq!(Index::new(2).since(Index::new(5)), 0, "none before");
        assert_eq!(Index::ZERO.prev(), Index::ZERO, "nothing before the start");
        assert_eq!(Index::new(u64::MAX).next(), None, "no index past the last");
        assert_eq!(Index::new(1).plus(2), Some(Index::new(3)), "two after #1");
        assert_eq!(Term::new(u64::MAX).next(), None, "no term past the last");
    }

    #[test]
    fn places_read_as_index_at_term() {
        let place = Position::new(Index::new(3), Term::new(2));
        assert_eq!(place.to_string(), "#3@t2", "index, then term");
        assert_eq!(place.index().get(), 3, "the raw index");
        assert_eq!(place.term().get(), 2, "the raw term");
    }
}
