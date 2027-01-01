//! The keys that a call touched.

use std::collections::BTreeSet;
use std::ops::Bound;

use crate::command::txn::{KeyRange, KvOp, ReadSet, WriteBatch};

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
        let written = self.written.iter().map(Vec::as_slice);
        written.filter(|key| before.reads(key) && !before.written.contains(*key))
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
