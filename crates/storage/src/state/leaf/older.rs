//! The versions of a key before the newest, as the key's leaf names them.

use std::borrow::Cow;

use oleaph_crypto::merkle::{Digest, Tree, Witness};

use super::past::Seeing;
use super::{Forgotten, digest, label, row};
use crate::state::versions::Entry;
use crate::state::{History, Version};

/// The tree over the versions of a key before the newest: what a state keeps
/// for a key written often, so that a write hashes only what it changes.
#[derive(Debug, Clone, Default)]
pub struct Older(Tree);

impl Older {
    /// Those of `rows`.
    pub(super) fn of(rows: &[Entry]) -> Self {
        let mut older = Self::default();
        older.fit(rows);
        older
    }

    /// Makes them those of `history`, that of the same key as it is now:
    /// what a version wrote never changes once another came after it.
    pub fn follow(&mut self, history: &History<'_>) {
        self.fit(history.rows().1);
    }

    /// Those of `rows`, of the same key at another time.
    pub(super) fn fitting(&self, rows: &[Entry]) -> Cow<'_, Self> {
        let ends = rows.first().zip(rows.last());
        if self.ends() == ends.map(|((first, _), (last, _))| (*first, *last)) {
            return Cow::Borrowed(self);
        }
        let mut older = self.clone();
        older.fit(rows);
        Cow::Owned(older)
    }

    /// Puts back `forgotten`.
    pub(super) fn restore(&mut self, forgotten: &[Forgotten]) {
        let mut batch = self.0.batch();
        for (version, digest) in forgotten.iter().map(Forgotten::named) {
            let _new = batch.insert(&label(version), digest);
        }
    }

    /// The root over them, if there are any.
    pub(in crate::state) fn root(&self) -> Option<Digest> {
        (!self.0.is_empty()).then(|| self.0.root())
    }

    /// Shows what `seeing` sees of them.
    pub(super) fn witness(&self, seeing: &Seeing) -> Witness {
        self.0.witness(seeing.range())
    }

    /// The first and the last of them.
    fn ends(&self) -> Option<(Version, Version)> {
        let version = |label: &[u8]| Some(Version::new(u64::from_be_bytes(label.try_into().ok()?)));
        let (first, last) = self.0.ends(&[])?;
        Some((version(first)?, version(last)?))
    }

    /// Takes out those `rows` has no more, and puts in those it has since.
    fn fit(&mut self, rows: &[Entry]) {
        let first = rows.first().map(|(version, _)| *version);
        while let Some((oldest, _)) = self.ends()
            && first.is_none_or(|first| oldest < first)
        {
            let _forgotten = self.0.remove(&label(oldest));
        }
        let last = rows.last().map(|(version, _)| *version);
        while let Some((_, newest)) = self.ends()
            && last.is_none_or(|last| newest > last)
        {
            let _later = self.0.remove(&label(newest));
        }
        let held = self.ends().map(|(_, newest)| newest);
        let known = rows.partition_point(|(version, _)| Some(*version) <= held);
        let mut batch = self.0.batch();
        for (version, value) in rows.iter().skip(known).map(row) {
            let _new = batch.insert(&label(version), digest(value));
        }
    }
}
