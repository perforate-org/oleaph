//! What a row has in a column that it says nothing of.

use std::time::Duration;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ValueType};
use leaph_gql::value::uuid::Uuid;
use leaph_sql::Missteps;
use leaph_sql::schema::Steps;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::source::Clause;
use crate::catalog::source::Source;
use crate::catalog::source::text;
use crate::catalog::table::choice;
use crate::catalog::table::sequence::{Sequence, decode_steps, encode_steps};

/// What the bytes that UUIDs are made of are derived for.
const DRAWN: &str = "oleaph 2026-12 uuids of new rows";

/// What a column has where a row says nothing of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Preset {
    /// What this comes to when the row is written, and how SQL says that.
    Source(Source<Expr>, String),
    /// The next number of the column's own [`Sequence`].
    Number {
        /// Whether a row may say another.
        giving: Giving,
        /// How that counts.
        steps: Steps,
        /// The mark of the catalog that the column came with: a column that
        /// is gone may come again, and counts from the beginning then.
        since: Mark,
        /// What it is called.
        called: Name,
    },
    /// The next number of this, which is there by itself or is that of another
    /// column.
    Next(Sequence),
    /// A new UUID, by how it is made.
    Uuid(Uuids),
    /// What this comes to for what else the row has, which may not say it.
    Computed(Clause),
}

/// What a row has in a column that it says nothing of, for whoever tells what
/// a table is like.
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "whoever tells has to tell of all")]
pub enum Filling<'c> {
    /// What this comes to when the row is written, and how SQL says that.
    Written(&'c Expr, &'c str),
    /// The next number of the column's own.
    Number(Giving),
    /// The next number of this, which is there by itself or is that of another
    /// column.
    Next(Sequence),
    /// A new UUID, by how it is made.
    Uuid(Uuids),
    /// What this comes to for what else the row has.
    Computed(&'c Clause),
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
    /// The next number of a column that is still to come, by a sequence of its
    /// own `called` so.
    pub(crate) const fn number(giving: Giving, steps: Steps, called: Name) -> Self {
        Self::Number {
            giving,
            steps,
            since: Mark::NONE,
            called,
        }
    }

    /// It, once the column keeps values of the type `now` in place of `before`.
    ///
    /// # Errors
    ///
    /// [`Missteps`] when the numbers of its own do not fit that.
    pub(crate) fn retyped(self, [before, now]: [&ValueType; 2]) -> Result<Self, Missteps> {
        match self {
            Self::Number {
                giving,
                steps,
                since,
                called,
            } => Ok(Self::Number {
                giving,
                steps: steps.retyped(before, now)?,
                since,
                called,
            }),
            Self::Next(_) | Self::Source(..) | Self::Uuid(_) | Self::Computed(_) => Ok(self),
        }
    }

    /// It, where a row may say another as `now` says, if it is a number of the
    /// column's own.
    pub(crate) const fn giving(mut self, now: Giving) -> Self {
        if let Self::Number { giving, .. } = &mut self {
            *giving = now;
        }
        self
    }

    /// It, where the column's own sequence counts by `now`, and comes with the catalog of `mark`.
    pub(crate) const fn stepping(mut self, now: Steps, mark: Mark) -> Self {
        if let Self::Number { steps, since, .. } = &mut self {
            *steps = now;
            *since = mark;
        }
        self
    }

    /// It, where the column's own sequence is called `now`.
    pub(in crate::catalog::table) fn recalled(mut self, now: &Name) -> Self {
        if let Self::Number { called, .. } = &mut self {
            *called = now.clone();
        }
        self
    }

    /// It, of a column that is to be another: the numbers of its own are those of
    /// one that is still to come.
    pub(in crate::catalog::table) const fn ended(mut self) -> Self {
        if let Self::Number { since, .. } = &mut self {
            *since = Mark::NONE;
        }
        self
    }

    /// It as it is told.
    pub(in crate::catalog::table) fn filling(&self) -> Filling<'_> {
        match self {
            Self::Source(source, written) => Filling::Written(source, written),
            Self::Number { giving, .. } => Filling::Number(*giving),
            Self::Next(sequence) => Filling::Next(*sequence),
            Self::Uuid(uuids) => Filling::Uuid(*uuids),
            Self::Computed(clause) => Filling::Computed(clause),
        }
    }

    /// It, of a column that comes with the catalog of `mark`, or that comes to
    /// number the rows with that.
    pub(in crate::catalog::table) const fn begun(mut self, mark: Mark) -> Self {
        if let Self::Number {
            since: since @ Mark::NONE,
            ..
        } = &mut self
        {
            *since = mark;
        }
        self
    }

    /// Appends `kind u8 | (expression written | giving u8 since u64 steps
    /// name | uuids u8 | sequence | clause)`.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Source(source, written) => {
                out.push(0);
                source.encode(out)?;
                put_bytes(out, written.as_bytes())?;
            }
            Self::Number {
                giving,
                steps,
                since,
                called,
            } => {
                out.push(1);
                out.push(match giving {
                    Giving::Free => 0,
                    Giving::Refused => 1,
                    Giving::Identity => 2,
                });
                out.extend_from_slice(&since.encode());
                encode_steps(*steps, out);
                called.encode(out)?;
            }
            Self::Next(sequence) => {
                out.push(3);
                sequence.encode(out);
            }
            Self::Computed(clause) => {
                out.push(4);
                clause.encode(out)?;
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
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Source(
                Source::decode(reader)?,
                text(reader)?.to_owned(),
            )),
            1 => Ok(Self::Number {
                giving: choice(reader, [Giving::Free, Giving::Refused, Giving::Identity])?,
                since: Mark::read(reader)?,
                steps: decode_steps(reader)?,
                called: Name::decode(reader)?,
            }),
            2 => choice(reader, [Uuids::Random, Uuids::Timely]).map(Self::Uuid),
            3 => Sequence::decode(reader).map(Self::Next),
            4 => Clause::decode(reader).map(Self::Computed),
            _ => Err(DecodeError::Invalid),
        }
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

/// When a column is added, and by whom: what the rows that there are get by
/// default is as if they were written then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occasion {
    now: Duration,
    by: Option<String>,
}

impl Occasion {
    /// It is `now`, since the Unix epoch, and `by` names who adds it, if that is
    /// known.
    #[must_use]
    pub fn new(now: Duration, by: Option<&Value>) -> Self {
        let by = match by {
            Some(Value::Text(name)) => Some(name.clone()),
            _ => None,
        };
        Self { now, by }
    }

    /// The time since the Unix epoch.
    pub(crate) const fn now(&self) -> Duration {
        self.now
    }

    /// The name of who adds it.
    pub(crate) fn by(&self) -> Option<&str> {
        self.by.as_deref()
    }

    /// Appends `seconds u64, nanoseconds u32, bytes(by)`; nobody is called
    /// nothing.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.now.as_secs().to_le_bytes());
        out.extend_from_slice(&self.now.subsec_nanos().to_le_bytes());
        put_bytes(out, self.by().unwrap_or_default().as_bytes())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let seconds = Duration::from_secs(reader.read()?);
        let nanos = Duration::from_nanos(reader.read::<u32>()?.into());
        let by = text(reader)?;
        Ok(Self {
            now: seconds.saturating_add(nanos),
            by: (!by.is_empty()).then(|| by.to_owned()),
        })
    }
}
