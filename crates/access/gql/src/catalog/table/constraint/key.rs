//! The columns that tell the rows of a table apart.

use oleaph_codec::{DecodeError, Reader};

use crate::catalog::index::by::By;
use crate::catalog::index::{Index, Sharing};
use crate::catalog::name::Name;

/// What a key is to its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Rank {
    /// The one that says which row is meant.
    Primary,
    /// Any other.
    Unique,
    /// Any other to which a NULL is a value as well, that one row may have.
    Alone,
}

/// Columns in which no two rows of a table have the same, all of them taken
/// together, unless there is a NULL among it
/// and it is not [`Rank::Alone`]. An index sees to that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    name: Name,
    by: By,
    rank: Rank,
}

impl Key {
    /// The one called `name`, of the columns `by`.
    pub(crate) const fn new(name: Name, by: By, rank: Rank) -> Self {
        Self { name, by, rank }
    }

    /// What it is called, as is the index that is made for it.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// It, called `name`.
    pub(in crate::catalog::table) fn called(&self, name: Name) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    /// It, of the columns `by`.
    pub(in crate::catalog::table) fn over(&self, by: By) -> Self {
        Self { by, ..self.clone() }
    }

    /// The columns, by their properties.
    #[must_use]
    pub const fn by(&self) -> &By {
        &self.by
    }

    /// What it is to its table.
    #[must_use]
    pub const fn rank(&self) -> Rank {
        self.rank
    }

    /// How many the index that sees to it lets have the same.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        match self.rank {
            Rank::Primary | Rank::Unique => Sharing::One,
            Rank::Alone => Sharing::Alone,
        }
    }

    /// Whether it sees to what `other` would: one index is enough for both.
    pub(crate) fn is_as(&self, other: &Self) -> bool {
        self.by.is_as(&other.by) && self.sharing() == other.sharing()
    }

    /// Whether `index` is what would see to it.
    pub(crate) fn is_seen_to(&self, index: &Index) -> bool {
        let by = index.plain();
        by.is_some_and(|by| self.by.is_as(&by)) && self.sharing() == index.sharing()
    }

    /// Appends `name | rank u8 | by`.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        out.push(match self.rank {
            Rank::Primary => 0,
            Rank::Unique => 1,
            Rank::Alone => 2,
        });
        self.by.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: Name::decode(reader)?,
            rank: match reader.read::<u8>()? {
                0 => Rank::Primary,
                1 => Rank::Unique,
                2 => Rank::Alone,
                _ => return Err(DecodeError::Invalid),
            },
            by: By::decode(reader)?,
        })
    }
}
