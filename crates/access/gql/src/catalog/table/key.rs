//! The columns that tell the rows of a table apart.

use oleaph_codec::{DecodeError, Reader};

use crate::catalog::by::By;
use crate::catalog::name::Name;

/// What a key is to its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Rank {
    /// The one that says which row is meant.
    Primary,
    /// Any other.
    Unique,
}

/// Columns in which no two rows of a table have the same, all of them taken
/// together, unless there is a NULL among it. An index sees to that.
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
    pub(super) fn called(&self, name: Name) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    /// It, of the columns `by`.
    pub(super) fn over(&self, by: By) -> Self {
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

    /// Appends `name | rank u8 | by`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        out.push(match self.rank {
            Rank::Primary => 0,
            Rank::Unique => 1,
        });
        self.by.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: Name::decode(reader)?,
            rank: match reader.read::<u8>()? {
                0 => Rank::Primary,
                1 => Rank::Unique,
                _ => return Err(DecodeError::Invalid),
            },
            by: By::decode(reader)?,
        })
    }
}
