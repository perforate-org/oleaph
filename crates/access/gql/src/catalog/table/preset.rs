//! What a row has in a column that it says nothing of.

use leaph_gql::ast::{Expr, ValueType};
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use super::source::Source;
use super::{Rows, choice};
use crate::catalog::mark::Mark;

/// How many numbers are taken of a sequence at once, at most, while they are
/// used up.
const MOST_AHEAD: u32 = 1024;

/// What a column has where a row says nothing of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Preset {
    /// What this comes to when the row is written.
    Source(Source<Expr>),
    /// The next number of the column's own [`Sequence`].
    Number {
        /// Whether a row may say another.
        giving: Giving,
        /// The mark of the catalog that the column came with: a column that
        /// is gone may come again, and counts from the beginning then.
        since: Mark,
    },
}

/// Whether a row may say what is to be in a column that numbers rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Giving {
    /// It may, and has that number then.
    Free,
    /// It has the one that the column gives.
    Refused,
}

impl Preset {
    /// The next number of a column that is still to come.
    pub(crate) const fn number(giving: Giving) -> Self {
        Self::Number {
            giving,
            since: Mark::NONE,
        }
    }

    /// It, of a column that comes with the catalog of `mark`.
    pub(super) fn begun(self, mark: Mark) -> Self {
        match self {
            Self::Number { giving, .. } => Self::Number {
                giving,
                since: mark,
            },
            Self::Source(source) => Self::Source(source),
        }
    }

    /// Appends `kind u8 | (expression | giving u8 | since u64)`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Source(source) => {
                out.push(0);
                source.encode(out)?;
            }
            Self::Number { giving, since } => {
                out.push(1);
                out.push(match giving {
                    Giving::Free => 0,
                    Giving::Refused => 1,
                });
                out.extend_from_slice(&since.encode());
            }
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        if choice(reader, [false, true])? {
            Ok(Self::Number {
                giving: choice(reader, [Giving::Free, Giving::Refused])?,
                since: Mark::read(reader)?,
            })
        } else {
            Source::decode(reader).map(Self::Source)
        }
    }
}

/// The numbers that a column gives to the rows of its table: from 1 on, each
/// once, some of them never. A column has one of its own from when it comes
/// to when it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sequence {
    rows: Rows,
    property: PropertyId,
    since: Mark,
    ahead: u32,
}

impl Sequence {
    /// That of the column for `property` in the table of `rows`, which keeps
    /// values of `kind` and came with the catalog of `since`.
    pub(super) const fn new(
        (rows, property): (Rows, PropertyId),
        kind: &ValueType,
        since: Mark,
    ) -> Self {
        Self {
            rows,
            property,
            since,
            // Of the small ones there are too few to leave some out.
            ahead: if matches!(kind, ValueType::Int16 { .. }) {
                1
            } else {
                MOST_AHEAD
            },
        }
    }

    /// The property that it numbers.
    pub(crate) const fn property(&self) -> PropertyId {
        self.property
    }

    /// How many of its numbers may be taken at once before they are asked
    /// for. Whoever stops then leaves them out.
    #[must_use]
    pub const fn ahead(&self) -> u32 {
        self.ahead
    }

    /// What tells it from every other of the namespace.
    #[must_use]
    pub fn name(&self) -> Vec<u8> {
        let mut name = vec![self.rows.tag()];
        name.extend_from_slice(&self.rows.number().to_be_bytes());
        name.extend_from_slice(&self.property.get().to_be_bytes());
        name.extend_from_slice(&self.since.encode());
        name
    }
}
