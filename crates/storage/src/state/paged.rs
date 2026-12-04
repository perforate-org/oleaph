//! Keys kept in pages on disk: a [`Tree`] from each key to its encoded
//! versions.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_tree::{Checkpoints, Tree, TreeError};

use super::medium::{Medium, Record, Swept};
use super::{Version, Versions};

/// Keys kept in pages: each key's [`Versions`] as
/// [`Versions::encode`] writes them, in a [`Tree`].
///
/// What it changes stays in the tree's page store in memory until the
/// store's next checkpoint.
#[derive(Debug)]
pub struct Paged {
    tree: Tree,
}

/// How many keys a sweep reads before it writes what it changed: what it
/// holds in memory at once.
const SWEEP_BATCH: usize = 1024;

impl Paged {
    /// The keys `tree` keeps.
    #[must_use]
    pub const fn new(tree: Tree) -> Self {
        Self { tree }
    }

    /// The tree the keys are kept in.
    #[must_use]
    pub fn into_tree(self) -> Tree {
        self.tree
    }

    /// How many batches of [`SWEEP_BATCH`] keys a walk over every key
    /// takes at most, the last one finding none left: what bounds the walk
    /// even if the tree's count of its keys were wrong.
    fn batches(&self) -> u64 {
        self.count()
            .div_ceil(u64::try_from(SWEEP_BATCH).unwrap_or(u64::MAX))
            .saturating_add(1)
    }

    /// Keeps `versions` as the versions of `key`.
    fn put(&mut self, key: &[u8], versions: &Versions) -> Result<(), PagedError> {
        let mut bytes = Vec::new();
        versions.encode(&mut bytes).map_err(PagedError::Encode)?;
        let _stored = self.tree.insert(key, &bytes)?;
        Ok(())
    }

    /// Sweeps the keys after `after`, at most [`SWEEP_BATCH`] of them, and
    /// says the last one, or `None` once none is left.
    fn sweep_batch(
        &mut self,
        after: Bound<&[u8]>,
        newest: Version,
        sweep: &mut impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<Option<Vec<u8>>, PagedError> {
        let mut changes = Vec::new();
        let mut last = None;
        for record in self
            .range(after, Bound::Unbounded, newest)
            .take(SWEEP_BATCH)
        {
            let (key, versions) = record?;
            let mut versions = versions.into_owned();
            match sweep(&key, &mut versions) {
                Swept::Same => {}
                Swept::Changed => changes.push((key.to_vec(), Some(versions))),
                Swept::Gone => changes.push((key.to_vec(), None)),
            }
            last = Some(key.into_owned());
        }
        for (key, versions) in changes {
            match versions {
                Some(versions) => self.put(&key, &versions)?,
                None => {
                    let _removed = self.tree.remove(&key)?;
                }
            }
        }
        Ok(last)
    }
}

/// Why keys kept in pages could not be read or kept.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PagedError {
    /// The tree failed.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// A key's versions do not decode.
    #[error("a key's versions do not decode: {0}")]
    Damaged(DecodeError),
    /// A key's versions are too long to encode.
    #[error("a key's versions do not encode: {0}")]
    Encode(std::io::Error),
}

/// The versions in `bytes`, none newer than `newest`.
fn decode(bytes: &[u8], newest: Version) -> Result<Versions, PagedError> {
    let mut reader = Reader::new(bytes);
    let versions = Versions::decode(&mut reader, newest).map_err(PagedError::Damaged)?;
    reader.finish().map_err(PagedError::Damaged)?;
    Ok(versions)
}

impl Medium for Paged {
    type Error = PagedError;
    type Range<'a> = PagedRange<'a>;

    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<Cow<'_, Versions>>, PagedError> {
        self.tree
            .get(key)?
            .map(|bytes| decode(&bytes, newest).map(Cow::Owned))
            .transpose()
    }

    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> PagedRange<'a> {
        PagedRange {
            entries: super::is_ordered(start, end).then(|| self.tree.range(start, end)),
            newest,
        }
    }

    fn count(&self) -> u64 {
        self.tree.len()
    }

    fn write(
        &mut self,
        key: Vec<u8>,
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        let mut versions = match self.tree.get(&key)? {
            Some(bytes) => decode(&bytes, newest)?,
            None => Versions::default(),
        };
        change(&mut versions);
        self.put(&key, &versions)
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        let mut after = None;
        for _ in 0..self.batches() {
            let bound = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
            match self.sweep_batch(bound, newest, &mut sweep)? {
                Some(last) => after = Some(last),
                None => return Ok(()),
            }
        }
        Ok(())
    }

    fn split_off(
        &mut self,
        at: &[u8],
        mut into: Self,
        newest: Version,
    ) -> Result<Self, PagedError> {
        for _ in 0..self.batches() {
            let moved: Vec<(Vec<u8>, Versions)> = self
                .range(Bound::Included(at), Bound::Unbounded, newest)
                .take(SWEEP_BATCH)
                .map(|record| {
                    record.map(|(key, versions)| (key.into_owned(), versions.into_owned()))
                })
                .collect::<Result<_, _>>()?;
            if moved.is_empty() {
                return Ok(into);
            }
            for (key, versions) in moved {
                into.put(&key, &versions)?;
                let _removed = self.tree.remove(&key)?;
            }
        }
        Ok(into)
    }

    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
        Some(self.tree.checkpoints())
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        self.tree.checkpointed()
    }
}

/// The keys of [`Paged`] between two bounds.
#[derive(Debug)]
pub struct PagedRange<'a> {
    /// `None` for an empty or reversed range.
    entries: Option<oleaph_tree::Range<'a>>,
    newest: Version,
}

impl<'a> Iterator for PagedRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.entries.as_mut()?.next()?;
        Some(entry.map_err(PagedError::from).and_then(|(key, bytes)| {
            Ok((Cow::Owned(key), Cow::Owned(decode(&bytes, self.newest)?)))
        }))
    }
}
