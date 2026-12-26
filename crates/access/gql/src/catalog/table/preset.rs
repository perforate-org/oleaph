//! What a row has in a column that it says nothing of.

use std::time::Duration;

use leaph_gql::ast::{Expr, ValueType};
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use super::source::Source;
use super::{Rows, choice};
use crate::catalog::mark::Mark;

/// How many numbers are taken of a sequence at once, at most, while they are
/// used up.
const MOST_AHEAD: u32 = 1024;

/// What the bytes that UUIDs are made of are derived for.
const DRAWN: &str = "oleaph 2026-12 uuids of new rows";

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
    /// A new UUID, by how it is made.
    Uuid(Uuids),
}

/// What a row has in a column that it says nothing of, for whoever tells what
/// a table is like.
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "whoever tells has to tell of all")]
pub enum Filling<'c> {
    /// What this comes to when the row is written.
    Written(&'c Expr),
    /// The next number of the column's own.
    Number(Giving),
    /// A new UUID, by how it is made.
    Uuid(Uuids),
}

/// Something that is made for each row that lacks it, and never twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Mint {
    /// The next number of this.
    Number(Sequence),
    /// A new UUID, by how it is made.
    Uuid(Uuids),
}

/// The new UUIDs of a column, by how they are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever makes them has to know them all"
)]
pub enum Uuids {
    /// Of version 4: nothing but random.
    Random,
    /// Of version 7: later ones sort after those before.
    Timely,
}

impl Uuids {
    /// `count` of them, made `since` the Unix epoch from a `seed` that nobody
    /// else has or will have, in the order that rows get them.
    #[must_use]
    pub fn drawn(self, seed: &[u8; 32], since: Duration, count: usize) -> Vec<Uuid> {
        let mut drawn = vec![[0; 16]; count];
        blake3::Hasher::new_derive_key(DRAWN)
            .update(seed)
            .finalize_xof()
            .fill(drawn.as_flattened_mut());
        let made = drawn.into_iter();
        match self {
            Self::Random => made.map(Uuid::random).collect(),
            Self::Timely => {
                let mut made: Vec<_> = made.map(|random| Uuid::timely(since, random)).collect();
                // Of one moment: the rows get them in their order.
                made.sort_unstable();
                made
            }
        }
    }
}

/// Whether a row may say what is to be in a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Giving {
    /// It may, and has that then.
    Free,
    /// The same, of a column that is an identity, as SQL has it.
    Identity,
    /// It has the number that the column gives, for good.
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

    /// It as it is told.
    pub(super) fn filling(&self) -> Filling<'_> {
        match self {
            Self::Source(source) => Filling::Written(source),
            Self::Number { giving, .. } => Filling::Number(*giving),
            Self::Uuid(uuids) => Filling::Uuid(*uuids),
        }
    }

    /// It, of a column that comes with the catalog of `mark`.
    pub(super) fn begun(self, mark: Mark) -> Self {
        match self {
            Self::Number { giving, .. } => Self::Number {
                giving,
                since: mark,
            },
            Self::Source(_) | Self::Uuid(_) => self,
        }
    }

    /// Appends `kind u8 | (expression | giving u8 | since u64 | uuids u8)`.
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
                    Giving::Identity => 2,
                });
                out.extend_from_slice(&since.encode());
            }
            Self::Uuid(uuids) => {
                out.push(2);
                out.push(match uuids {
                    Uuids::Random => 0,
                    Uuids::Timely => 1,
                });
            }
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Source::decode(reader).map(Self::Source),
            1 => Ok(Self::Number {
                giving: choice(reader, [Giving::Free, Giving::Refused, Giving::Identity])?,
                since: Mark::read(reader)?,
            }),
            2 => choice(reader, [Uuids::Random, Uuids::Timely]).map(Self::Uuid),
            _ => Err(DecodeError::Invalid),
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
        kind: &Source<ValueType>,
        since: Mark,
    ) -> Self {
        Self {
            rows,
            property,
            since,
            // Of the small ones there are too few to leave some out.
            ahead: if kind.has_few() { 1 } else { MOST_AHEAD },
        }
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use super::Uuids;

    #[test]
    fn uuids_are_told_apart_by_the_seed_and_sort_by_the_moment() {
        let moment = Duration::from_millis(5);
        for uuids in [Uuids::Random, Uuids::Timely] {
            let made = [1, 2].map(|seed| uuids.drawn(&[seed; 32], moment, 100));
            assert_eq!(made[0], uuids.drawn(&[1; 32], moment, 100), "{uuids:?}");
            let each: BTreeSet<_> = made.iter().flatten().collect();
            assert_eq!(each.len(), 200, "{uuids:?}");
        }
        let before = Uuids::Timely.drawn(&[1; 32], moment, 100);
        assert!(before.is_sorted(), "as the rows are");
        let after = Uuids::Timely.drawn(&[1; 32], Duration::from_millis(6), 1);
        assert!(before[99] < after[0], "later ones");
    }
}
