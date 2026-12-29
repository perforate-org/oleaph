//! How much a tree, or a part of it, holds: its entries, those of them
//! that are live, and the bytes of their keys and values.

use oleaph_codec::{DecodeError, Reader};

/// Whether an entry is one to come to in a walk of the [live](Self::Live)
/// ones: see [`Range::live`](crate::Range::live).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Life {
    /// It is, as every entry whose owner says nothing else.
    Live,
    /// It is not: its owner keeps it, but holds nothing under its key now.
    Dead,
}

impl Life {
    /// The bytes it takes in a page: a tag.
    pub(crate) const SIZE: usize = size_of::<u8>();

    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Dead => 0,
            Self::Live => 1,
        }
    }

    /// What [`Life::tag`] stands for.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            0_u8 => Ok(Self::Dead),
            1 => Ok(Self::Live),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// How many entries a tree or a subtree of it holds, how many of them are
/// live, and how many bytes their keys and values take together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    count: u64,
    live: u64,
    bytes: u64,
}

impl Tally {
    /// Nothing at all.
    pub(crate) const ZERO: Self = Self::new((0, 0), 0);

    /// The bytes it takes in a page: `entries u64 | live u64 | bytes u64`.
    pub(crate) const SIZE: usize = 3 * size_of::<u64>();

    /// `count` entries, `live` of them live, of `bytes` together.
    #[must_use]
    pub const fn new((count, live): (u64, u64), bytes: u64) -> Self {
        Self { count, live, bytes }
    }

    /// One entry of `bytes`.
    pub(crate) const fn one(bytes: u64, life: Life) -> Self {
        match life {
            Life::Live => Self::new((1, 1), bytes),
            Life::Dead => Self::new((1, 0), bytes),
        }
    }

    /// How many entries.
    #[must_use]
    pub const fn count(self) -> u64 {
        self.count
    }

    /// How many of the entries are live.
    #[must_use]
    pub const fn live(self) -> u64 {
        self.live
    }

    /// How many bytes their keys and values take.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    /// Its bytes in a page.
    pub(crate) fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        let parts = [self.count, self.live, self.bytes];
        let parts = parts.iter().flat_map(|part| part.to_le_bytes());
        for (to, from) in bytes.iter_mut().zip(parts) {
            *to = from;
        }
        bytes
    }

    /// The tally that [`Tally::to_bytes`] wrote.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new((reader.read()?, reader.read()?), reader.read()?))
    }

    pub(crate) const fn plus(self, other: Self) -> Self {
        Self::new(
            (
                self.count.saturating_add(other.count),
                self.live.saturating_add(other.live),
            ),
            self.bytes.saturating_add(other.bytes),
        )
    }

    pub(crate) const fn minus(self, other: Self) -> Self {
        Self::new(
            (
                self.count.saturating_sub(other.count),
                self.live.saturating_sub(other.live),
            ),
            self.bytes.saturating_sub(other.bytes),
        )
    }

    /// The tally after `change`.
    pub(crate) const fn recount(self, change: Count) -> Self {
        match change {
            Count::Added(came) => self.plus(came),
            Count::Removed(went) => self.minus(went),
            Count::Replaced { was, now } => self.minus(was).plus(now),
        }
    }
}

/// An entry that came, by its tally; one that went; or one that is another
/// now.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Count {
    Added(Tally),
    Removed(Tally),
    Replaced { was: Tally, now: Tally },
}
