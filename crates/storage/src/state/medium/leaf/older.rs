//! The versions of a key before the newest, as the key's leaf names them.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_crypto::merkle::{Digest, Tree, Witness};

use super::row::{digest, label};
use crate::state::Version;
use crate::state::versions::{Entry, Row, row};

/// A version of a key that a state forgot: what it wrote, by its digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forgotten {
    version: Version,
    wrote: Digest,
}

impl Forgotten {
    /// `version`, which wrote `value`, or removed the key.
    #[must_use]
    pub fn of(version: Version, value: Option<&[u8]>) -> Self {
        Self {
            version,
            wrote: digest(value),
        }
    }

    /// The version and its digest.
    pub(super) const fn named(&self) -> (Version, Digest) {
        (self.version, self.wrote)
    }

    /// The version.
    pub(in crate::state::medium) const fn version(&self) -> Version {
        self.version
    }

    /// The version and what it wrote, if its digest tells: a removal.
    pub(in crate::state::medium) fn row(&self) -> Option<Row<'static>> {
        (self.wrote == digest(None)).then_some((self.version, None))
    }
}

/// The versions a read may see that finds a certain one: a tree has that
/// one alone among them, or, when it finds none, none.
pub(super) struct Seeing {
    first: [u8; 8],
    last: [u8; 8],
}

impl Seeing {
    /// Those a read at `at` may see that finds `read`.
    pub(super) fn of(read: Option<Version>, at: Version) -> Self {
        Self {
            first: label(read.unwrap_or(Version::ZERO)),
            last: label(at),
        }
    }

    /// Whether `label` is that of the first.
    pub(super) fn starts_with(&self, label: &[u8]) -> bool {
        self.first == label
    }

    /// Their labels, the first and the last included.
    pub(super) const fn range(&self) -> (Bound<&[u8]>, Bound<&[u8]>) {
        (Bound::Included(&self.first), Bound::Included(&self.last))
    }
}

/// The first and the last of `rows`.
fn ends(rows: &[Entry]) -> Option<(Version, Version)> {
    let ((first, _), (last, _)) = rows.first().zip(rows.last())?;
    Some((*first, *last))
}

/// The tree over the versions of a key before the newest: what a state keeps
/// for a key written often, so that a write hashes only what it changes.
#[derive(Debug, Clone, Default)]
pub struct Older {
    tree: Tree,
    /// The first and the last of them, which lie far apart in the tree: every
    /// write asks for them.
    ends: Option<(Version, Version)>,
}

impl Older {
    /// Those of `forgotten` and, after them, of `rows`. `known` are those of
    /// the same key at another time, if they are at hand.
    pub(in crate::state::medium) fn then<'k>(
        known: Option<&'k Self>,
        forgotten: &[Forgotten],
        rows: &[Entry],
    ) -> Cow<'k, Self> {
        let mut older = known.map_or_else(Cow::default, Cow::Borrowed);
        if older.ends != ends(rows) {
            older.to_mut().fit(rows);
        }
        if !forgotten.is_empty() {
            older.to_mut().restore(forgotten);
        }
        older
    }

    /// Puts back `forgotten`.
    fn restore(&mut self, forgotten: &[Forgotten]) {
        let mut batch = self.tree.batch();
        for (version, digest) in forgotten.iter().map(Forgotten::named) {
            let _new = batch.insert(&label(version), digest);
        }
        drop(batch);
        self.ends = self.found();
    }

    /// The root over them, if there are any.
    pub(super) fn root(&self) -> Option<Digest> {
        (!self.tree.is_empty()).then(|| self.tree.root())
    }

    /// Shows what `seeing` sees of them.
    pub(super) fn witness(&self, seeing: &Seeing) -> Witness {
        self.tree.witness(seeing.range())
    }

    /// The first and the last of them, as the tree has them.
    fn found(&self) -> Option<(Version, Version)> {
        let version = |label: &[u8]| Some(Version::new(u64::from_be_bytes(label.try_into().ok()?)));
        let (first, last) = self.tree.ends(&[])?;
        Some((version(first)?, version(last)?))
    }

    /// Makes them those of `rows`, of the same key at another time: what a
    /// version wrote never changes once another came after it. Hashes only
    /// those it had not.
    pub(in crate::state::medium) fn fit(&mut self, rows: &[Entry]) {
        let first = rows.first().map(|(version, _)| *version);
        while let Some((oldest, _)) = self.ends
            && first.is_none_or(|first| oldest < first)
        {
            let Some(_forgotten) = self.tree.remove(&label(oldest)) else {
                break;
            };
            self.ends = self.found();
        }
        let last = rows.last().map(|(version, _)| *version);
        while let Some((_, newest)) = self.ends
            && last.max(Some(newest)) != last
        {
            let Some(_later) = self.tree.remove(&label(newest)) else {
                break;
            };
            self.ends = self.found();
        }
        let held = self.ends.map(|(_, newest)| newest);
        let known = rows.partition_point(|(version, _)| Some(*version) <= held);
        let mut batch = self.tree.batch();
        for (version, value) in rows.iter().skip(known).map(row) {
            let _new = batch.insert(&label(version), digest(value));
        }
        drop(batch);
        let oldest = self.ends.map(|(oldest, _)| oldest);
        self.ends = oldest.or(first).zip(last);
    }
}
