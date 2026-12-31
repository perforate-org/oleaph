//! How much a tree, or a part of it, holds: its entries, those of them
//! that are live, those that are due, and the bytes of their keys and values.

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

/// Whether an entry is one its owner has to come back to: see
/// [`Range::due`](crate::Range::due).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Upkeep {
    /// It is not, as every entry whose owner says nothing else.
    None,
    /// It is: something about it is to change later.
    Due,
}

/// What the owner of an entry says of it beside its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Standing {
    life: Life,
    upkeep: Upkeep,
}

impl Standing {
    /// An entry whose owner says nothing.
    pub(crate) const PLAIN: Self = Self {
        life: Life::Live,
        upkeep: Upkeep::None,
    };

    #[cfg(test)]
    pub(crate) const fn new(life: Life, upkeep: Upkeep) -> Self {
        Self { life, upkeep }
    }

    /// The same, of an entry that is `life`.
    pub(crate) const fn living(self, life: Life) -> Self {
        Self { life, ..self }
    }

    /// The same, of an entry that is `upkeep`.
    pub(crate) const fn needing(self, upkeep: Upkeep) -> Self {
        Self { upkeep, ..self }
    }

    /// The bytes it takes in a page: a tag.
    pub(crate) const SIZE: usize = size_of::<u8>();

    pub(crate) const fn tag(self) -> u8 {
        match (self.life, self.upkeep) {
            (Life::Dead, Upkeep::None) => 0,
            (Life::Live, Upkeep::None) => 1,
            (Life::Dead, Upkeep::Due) => 2,
            (Life::Live, Upkeep::Due) => 3,
        }
    }

    /// What [`Standing::tag`] stands for.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (life, upkeep) = match reader.read()? {
            0_u8 => (Life::Dead, Upkeep::None),
            1 => (Life::Live, Upkeep::None),
            2 => (Life::Dead, Upkeep::Due),
            3 => (Life::Live, Upkeep::Due),
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self { life, upkeep })
    }
}

/// How many entries a tree or a subtree of it holds, how many of them are
/// live and how many are due, and how many bytes their keys and values take together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    count: u64,
    live: u64,
    due: u64,
    bytes: u64,
}

impl Tally {
    /// Nothing at all.
    pub(crate) const ZERO: Self = Self::new((0, 0, 0), 0);

    /// The bytes it takes in a page: `entries u64 | live u64 | due u64 |
    /// bytes u64`.
    pub(crate) const SIZE: usize = 4 * size_of::<u64>();

    /// `count` entries, `live` of them live and `due` of them due, of `bytes`
    /// together.
    #[must_use]
    pub const fn new((count, live, due): (u64, u64, u64), bytes: u64) -> Self {
        Self {
            count,
            live,
            due,
            bytes,
        }
    }

    /// One entry of `bytes`.
    pub(crate) const fn one(bytes: u64, standing: Standing) -> Self {
        let live = match standing.life {
            Life::Live => 1,
            Life::Dead => 0,
        };
        let due = match standing.upkeep {
            Upkeep::Due => 1,
            Upkeep::None => 0,
        };
        Self::new((1, live, due), bytes)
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

    /// How many of the entries are due.
    #[must_use]
    pub const fn due(self) -> u64 {
        self.due
    }

    /// How many bytes their keys and values take.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    /// Its bytes in a page.
    pub(crate) fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        let parts = [self.count, self.live, self.due, self.bytes];
        let parts = parts.iter().flat_map(|part| part.to_le_bytes());
        for (to, from) in bytes.iter_mut().zip(parts) {
            *to = from;
        }
        bytes
    }

    /// The tally that [`Tally::to_bytes`] wrote.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let counts = (reader.read()?, reader.read()?, reader.read()?);
        Ok(Self::new(counts, reader.read()?))
    }

    pub(crate) const fn plus(self, other: Self) -> Self {
        Self::new(
            (
                self.count.saturating_add(other.count),
                self.live.saturating_add(other.live),
                self.due.saturating_add(other.due),
            ),
            self.bytes.saturating_add(other.bytes),
        )
    }

    pub(crate) const fn minus(self, other: Self) -> Self {
        Self::new(
            (
                self.count.saturating_sub(other.count),
                self.live.saturating_sub(other.live),
                self.due.saturating_sub(other.due),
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
