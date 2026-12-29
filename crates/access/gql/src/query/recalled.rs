//! What whoever asked may ask for again: the numbers that sequences gave.

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::Catalog;
use crate::catalog::table::sequence::Sequence;

/// Of a number that a sequence gave.
const GIVEN: u8 = 0;

/// Of one that it was set to.
const SET: u8 = 1;

/// A number that a sequence is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recalled {
    /// What the sequence is told from all others by.
    of: Vec<u8>,
    number: i64,
    by: By,
}

/// How a sequence came to be at a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// It gave that.
    Giving,
    /// It was set to it.
    Setting,
}

impl Recalled {
    /// `number`, which `sequence` gave.
    #[must_use]
    pub fn given(sequence: &Sequence, number: i64) -> Self {
        Self::of(sequence, number, By::Giving)
    }

    /// `number`, which `sequence` was set to.
    #[must_use]
    pub fn set(sequence: &Sequence, number: i64) -> Self {
        Self::of(sequence, number, By::Setting)
    }

    /// Whether the sequence that it is of is in `catalog`.
    pub(super) fn is_known(&self, catalog: &Catalog) -> bool {
        catalog.sequence_told(&self.of).is_some()
    }

    /// `number` of `sequence`, which came to it `by` that.
    fn of(sequence: &Sequence, number: i64, by: By) -> Self {
        let of = sequence.name();
        Self { of, number, by }
    }

    /// Appends `of bytes | number i64 | by u8`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, &self.of)?;
        out.extend_from_slice(&self.number.to_le_bytes());
        out.push(match self.by {
            By::Giving => GIVEN,
            By::Setting => SET,
        });
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            of: reader.bytes()?.to_vec(),
            number: reader.read::<u64>()?.cast_signed(),
            by: match reader.read::<u8>()? {
                GIVEN => By::Giving,
                SET => By::Setting,
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

/// Appends `all` to `out`.
pub(super) fn encode(all: &[Recalled], out: &mut Vec<u8>) -> std::io::Result<()> {
    put_count(out, all.len())?;
    all.iter().try_for_each(|recalled| recalled.encode(out))
}

/// Takes what [`encode`] appended off the front of `reader`.
pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Vec<Recalled>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| Recalled::decode(reader)).collect()
}

/// Whose sequences are: two that are not of the same may be told from others by the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is nobody else")]
pub enum Whose {
    /// Those of a space.
    Shared,
    /// Those of one connection only.
    Own,
}

impl Whose {
    /// What the one that is told by `of` among its own is told from all others by.
    fn name(self, mut of: Vec<u8>) -> Vec<u8> {
        of.push(match self {
            Self::Shared => 0,
            Self::Own => 1,
        });
        of
    }
}

/// The numbers that a session had last: `currval` and `lastval`.
#[derive(Debug, Clone, Default)]
pub struct Memory {
    held: BTreeMap<Vec<u8>, i64>,
    /// The sequence that gave one last.
    last: Option<Vec<u8>>,
}

impl Memory {
    /// Has it know of `all`, the last of which came last, which are of sequences that are
    /// `there`.
    pub fn keep(&mut self, all: &[Recalled], there: Whose) {
        for Recalled { of, number, by } in all {
            let of = there.name(of.clone());
            let _before = self.held.insert(of.clone(), *number);
            if *by == By::Giving {
                self.last = Some(of);
            }
        }
    }

    /// The number that it had last of `sequence`, which is `there`.
    #[must_use]
    pub fn current(&self, sequence: &Sequence, there: Whose) -> Option<i64> {
        self.held.get(&there.name(sequence.name())).copied()
    }

    /// The number that it had last of the sequence that gave it one last.
    #[must_use]
    pub fn last(&self) -> Option<i64> {
        self.held.get(self.last.as_ref()?).copied()
    }

    /// Forgets all of it.
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}
