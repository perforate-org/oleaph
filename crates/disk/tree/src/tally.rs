//! How much a tree, or a part of it, holds: its entries and the bytes
//! of their keys and values.

/// How many entries a tree or a subtree of it holds, and how many bytes
/// their keys and values take together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    count: u64,
    bytes: u64,
}

impl Tally {
    /// Nothing at all.
    pub(crate) const ZERO: Self = Self { count: 0, bytes: 0 };

    /// `count` entries of `bytes` together.
    #[must_use]
    pub const fn new(count: u64, bytes: u64) -> Self {
        Self { count, bytes }
    }

    /// One entry of `bytes`.
    pub(crate) const fn one(bytes: u64) -> Self {
        Self::new(1, bytes)
    }

    /// How many entries.
    #[must_use]
    pub const fn count(self) -> u64 {
        self.count
    }

    /// How many bytes their keys and values take.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    pub(crate) const fn plus(self, other: Self) -> Self {
        Self::new(
            self.count.saturating_add(other.count),
            self.bytes.saturating_add(other.bytes),
        )
    }

    pub(crate) const fn minus(self, other: Self) -> Self {
        Self::new(
            self.count.saturating_sub(other.count),
            self.bytes.saturating_sub(other.bytes),
        )
    }

    /// The tally after `change`.
    pub(crate) const fn recount(self, change: Count) -> Self {
        match change {
            Count::Added(bytes) => self.plus(Self::one(bytes)),
            Count::Removed(bytes) => self.minus(Self::one(bytes)),
            Count::Replaced { was, now } => Self::new(
                self.count,
                self.bytes.saturating_sub(was).saturating_add(now),
            ),
        }
    }
}

/// An entry that came, of so many bytes of key and value; one that went;
/// or a value that changed its length.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Count {
    Added(u64),
    Removed(u64),
    Replaced { was: u64, now: u64 },
}
