//! The keys that a call touched.

mod claims;

use std::collections::BTreeSet;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

pub use self::claims::Claims;
use crate::command::txn::{KeyRange, KvOp, ReadSet, Transaction, WriteBatch};
use crate::error::{Error, Result};

/// The keys that a call read and wrote, also where it stopped to await an
/// answer. What it did in a graph is no part of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Touches {
    read: ReadSet,
    written: BTreeSet<Vec<u8>>,
}

impl Touches {
    /// Those of a call that read `read` and would write `batch`.
    pub(super) fn of(read: ReadSet, batch: &WriteBatch) -> Self {
        let written = batch.ops().iter().map(KvOp::key).map(<[u8]>::to_vec);
        Self {
            read,
            written: written.collect(),
        }
    }

    /// That `reads` were read and `writes` written.
    #[must_use]
    pub fn new(
        reads: impl IntoIterator<Item = Vec<u8>>,
        writes: impl IntoIterator<Item = Vec<u8>>,
    ) -> Self {
        Self {
            read: ReadSet::new(reads.into_iter().collect(), Vec::new()),
            written: writes.into_iter().collect(),
        }
    }

    /// Those of the `transaction` that a call wrote.
    #[must_use]
    pub fn of_transaction(transaction: &Transaction) -> Self {
        Self::of(transaction.reads().clone(), transaction.writes())
    }

    /// That those of `other` were touched too.
    pub fn add(&mut self, other: &Self) {
        let mut ranges = self.read.ranges().to_vec();
        for range in other.read.ranges() {
            if !ranges.contains(range) {
                ranges.push(range.clone());
            }
        }
        let keys = self.read.keys().union(other.read.keys());
        self.read = ReadSet::new(keys.cloned().collect(), ranges);
        self.written.extend(other.written.iter().cloned());
    }

    /// The keys that were written, or would be.
    pub fn written(&self) -> impl Iterator<Item = &[u8]> {
        self.written.iter().map(Vec::as_slice)
    }

    /// The keys that were read one by one.
    fn read(&self) -> impl Iterator<Item = &[u8]> {
        self.read.keys().iter().map(Vec::as_slice)
    }

    /// The ranges of keys that were read.
    fn ranges(&self) -> impl Iterator<Item = &KeyRange> {
        self.read.ranges().iter()
    }

    /// Whether nothing was written, or would be.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        self.written.is_empty()
    }

    /// Appends what was read as a [`Transaction`] encodes it, then
    /// `count u32 | written key*`, each key length prefixed.
    ///
    /// # Errors
    ///
    /// When there is more than fits.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.read.encode(out)?;
        let count = u32::try_from(self.written.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for key in &self.written {
            put_bytes(out, key).map_err(Error::too_large)?;
        }
        Ok(())
    }

    /// Reads what [`Touches::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let read = ReadSet::decode(reader)?;
        let mut written = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let _new = written.insert(reader.bytes()?.to_vec());
        }
        Ok(Self { read, written })
    }

    fn reads(&self, key: &[u8]) -> bool {
        self.read.keys().contains(key) || self.read.ranges().iter().any(|read| read.contains(key))
    }

    /// Whether a call that touches `other` waits while one that touched this
    /// awaits an answer: it would write what this one read or wrote, or read
    /// what this one wrote.
    #[must_use]
    pub fn holds_back(&self, other: &Self) -> bool {
        let mut theirs = other.written.iter();
        theirs.any(|key| self.written.contains(key) || self.reads(key))
            || self.written.iter().any(|key| other.reads(key))
    }

    /// The keys that this wrote though `before`, what the same call had
    /// touched when it sent a request that cannot be taken back, had only read
    /// them: two such calls side by side both send theirs.
    pub fn unclaimed<'own>(&'own self, before: &'own Self) -> impl Iterator<Item = &'own [u8]> {
        self.written()
            .filter(|key| before.reads(key) && !before.written.contains(*key))
    }
}

/// Notes the keys that a call reads, where somebody asks for them.
#[derive(Debug, Default)]
pub(super) struct Reading(Option<ReadSet>);

impl Reading {
    /// Notes them, for somebody who asks.
    pub(super) fn noted() -> Self {
        Self(Some(ReadSet::default()))
    }

    pub(super) fn key(&mut self, key: &[u8]) {
        if let Some(read) = &mut self.0 {
            read.add_key(key);
        }
    }

    pub(super) fn between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        if let Some(read) = &mut self.0 {
            read.add_range(KeyRange::new(start, end));
        }
    }

    /// What was noted.
    pub(super) fn into_set(self) -> ReadSet {
        self.0.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_that_was_read_before_is_noted_once() {
        let range =
            |start: &[u8], end: &[u8]| KeyRange::new(Bound::Included(start), Bound::Excluded(end));
        let of = |ranges| Touches::of(ReadSet::new(BTreeSet::new(), ranges), &WriteBatch::new());
        let mut touched = of(vec![range(b"a", b"c")]);
        let both = of(vec![range(b"a", b"c"), range(b"x", b"z")]);
        touched.add(&both);
        assert_eq!(touched, both);
    }
}
