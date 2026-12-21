//! Keys kept in pages on disk: a [`Tree`] from each key to its encoded
//! versions.

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Partitions, Stored as StoredGraph, StoredError};
use oleaph_pages::Pages;
use oleaph_tree::{Checkpointed, Removed, Stored, Tally, Tree, TreeError};

use super::medium::{Checkpoints, Keeping, Keys, Medium, Record, Swept, split};
use super::{Footprint, Version, Versions};

/// Keys kept in pages: each key's [`Versions`] as
/// [`Versions::encode`] writes them, in a [`Tree`].
///
/// Beside them is the shard's graph, in a page space of its own that
/// checkpoints with them as one: see [`Checkpoints`].
///
/// What it changes stays in the tree's page store in memory until the
/// store's next checkpoint.
#[derive(Debug)]
pub struct Paged {
    tree: Tree,
    graph: StoredGraph,
}

/// The directory, in that of the keys' pages, of the graph's.
const GRAPH: &str = "graph";

/// How many keys a sweep reads before it writes what it changed: what it
/// holds in memory at once.
const SWEEP_BATCH: usize = 1024;

impl Paged {
    /// The keys kept in the pages in `dir`, and their graph, as of their
    /// newest checkpoint; none in a new `dir`.
    ///
    /// # Errors
    ///
    /// When the pages cannot be read, or the keys' checkpoint names no
    /// checkpoint of the graph that the graph's pages hold.
    pub fn open(dir: &Path) -> Result<Self, PagedError> {
        let tree = Tree::open(Pages::open(dir).map_err(TreeError::from)?)?;
        let seq = match tree.checkpointed() {
            None => 0,
            Some(meta) => split(meta).ok_or(PagedError::Unpaired)?.1,
        };
        let graph = StoredGraph::open_at(&dir.join(GRAPH), seq)?;
        Ok(Self { tree, graph })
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
        let _stored = self.tree.insert(key, &encode(versions)?)?;
        Ok(())
    }

    /// Keeps `versions` as the versions of `key`, or with `None` keeps
    /// none: says whether the key came or went.
    pub(super) fn set(
        &mut self,
        key: &[u8],
        versions: Option<&Versions>,
    ) -> Result<Shift, PagedError> {
        Ok(match versions {
            Some(versions) => match self.tree.insert(key, &encode(versions)?)? {
                Stored::Added => Shift::Came,
                Stored::Replaced | _ => Shift::Stayed,
            },
            None => match self.tree.remove(key)? {
                Removed::Removed => Shift::Went,
                Removed::Absent | _ => Shift::Stayed,
            },
        })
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

/// What [`Paged::set`] did to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shift {
    /// It was not kept, and is now.
    Came,
    /// It was kept, and is not now.
    Went,
    /// It is kept as it was, or not kept as it was not.
    Stayed,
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
    /// The graph kept beside the keys failed.
    #[error(transparent)]
    Graph(#[from] StoredError),
    /// The keys' checkpoint names no checkpoint of their graph.
    #[error("the keys' checkpoint names no checkpoint of their graph")]
    Unpaired,
}

/// `versions` as [`Versions::encode`] writes them.
fn encode(versions: &Versions) -> Result<Vec<u8>, PagedError> {
    let mut bytes = Vec::new();
    versions.encode(&mut bytes).map_err(PagedError::Encode)?;
    Ok(bytes)
}

/// The versions in `bytes`, none newer than `newest`.
fn decode(bytes: &[u8], newest: Version) -> Result<Versions, PagedError> {
    let mut reader = Reader::new(bytes);
    let versions = Versions::decode(&mut reader, newest).map_err(PagedError::Damaged)?;
    reader.finish().map_err(PagedError::Damaged)?;
    Ok(versions)
}

/// The versions a tree keeps as `bytes`, if it keeps any, none newer than
/// `newest`.
fn versions_in(
    bytes: Option<Vec<u8>>,
    newest: Version,
) -> Result<Option<Cow<'static, Versions>>, PagedError> {
    bytes
        .map(|bytes| decode(&bytes, newest).map(Cow::Owned))
        .transpose()
}

impl Keys for Paged {
    type Error = PagedError;
    type Range<'a> = PagedRange<'a>;

    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<Cow<'_, Versions>>, PagedError> {
        versions_in(self.tree.get(key)?, newest)
    }

    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, newest, || self.tree.range(start, end))
    }

    fn count(&self) -> u64 {
        self.tree.len()
    }

    fn keeping(&self) -> Keeping {
        Keeping::InPages
    }

    fn footprint(&self, _newest: Version) -> Result<Footprint, PagedError> {
        Ok(Footprint::of_tally(self.tree.tally()))
    }

    fn middle(&self, _newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        middle_of(
            self.tree.tally(),
            |half| self.tree.reaching(weigh, half),
            |key| {
                self.tree
                    .range(Bound::Excluded(key), Bound::Unbounded)
                    .next()
            },
        )
    }
}

/// The keys of [`Paged`] as the newest checkpoint of its pages held them.
///
/// They read as they were while the keys go on changing: what a snapshot
/// of them sends. The checkpoint's files stay readable while it is held.
#[derive(Debug, Clone)]
pub struct PagedCheckpoint {
    tree: Checkpointed,
}

impl PagedCheckpoint {
    /// The keys `tree` holds.
    #[must_use]
    pub const fn new(tree: Checkpointed) -> Self {
        Self { tree }
    }

    /// The owner's bytes of the checkpoint.
    #[must_use]
    pub fn meta(&self) -> &[u8] {
        let meta = self.tree.meta();
        split(meta).map_or(meta, |(meta, _)| meta)
    }
}

impl Keys for PagedCheckpoint {
    type Error = PagedError;
    type Range<'a> = PagedRange<'a>;

    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<Cow<'_, Versions>>, PagedError> {
        versions_in(self.tree.get(key)?, newest)
    }

    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, newest, || self.tree.range(start, end))
    }

    fn count(&self) -> u64 {
        self.tree.len()
    }

    fn footprint(&self, _newest: Version) -> Result<Footprint, PagedError> {
        Ok(Footprint::of_tally(self.tree.tally()))
    }

    fn middle(&self, _newest: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        middle_of(
            self.tree.tally(),
            |half| self.tree.reaching(weigh, half),
            |key| {
                self.tree
                    .range(Bound::Excluded(key), Bound::Unbounded)
                    .next()
            },
        )
    }
}

impl Medium for Paged {
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), PagedError> {
        let _stored = self.tree.update(key, |bytes| {
            let mut versions = match bytes {
                Some(bytes) => decode(bytes, newest)?,
                None => Versions::default(),
            };
            change(&mut versions);
            encode(&versions)
        })?;
        Ok(())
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

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        let Some(versions) = self.versions(key, newest)?.filter(|versions| due(versions)) else {
            return Ok(None);
        };
        let mut versions = versions.into_owned();
        let (swept, tells) = sweep(key, &mut versions);
        match swept {
            Swept::Same => {}
            Swept::Changed => self.put(key, &versions)?,
            Swept::Gone => {
                let _removed = self.tree.remove(key)?;
            }
        }
        Ok(Some(tells))
    }

    /// Forks the pages into `into`'s store and cuts each tree at `at`:
    /// no key is copied; see [`Tree::split_off`].
    /// The graph does not move: the shard's state moves its partitions.
    fn split_off(&mut self, at: &[u8], into: Self, _newest: Version) -> Result<Self, PagedError> {
        Ok(Self {
            tree: self.tree.split_off(at, into.tree)?,
            graph: into.graph,
        })
    }

    fn checkpoints(&mut self) -> Result<Option<Checkpoints<'_>>, PagedError> {
        Ok(Some(Checkpoints::new(
            self.tree.checkpoints(),
            &mut self.graph,
        )))
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        Some(split(self.tree.checkpointed()?)?.0)
    }

    fn read_graph(&mut self) -> Result<Option<Partitions>, PagedError> {
        Ok(Some(self.graph.read()?))
    }

    fn checkpointed_keys(&self) -> Result<Option<Checkpointed>, TreeError> {
        self.tree.checkpointed_tree()
    }
}

/// Weighs a tally of a tree's entries as their [`Footprint`].
const fn weigh(tally: Tally) -> u64 {
    Footprint::of_tally(tally).bytes()
}

/// The middle of a tree's keys, as [`Keys::middle`] says, from the tally
/// of them all: the key after the one at which the keys up to it, by
/// `reaching`, weigh half, which `after` finds, or that one when it is the
/// last.
fn middle_of(
    tally: Tally,
    reaching: impl FnOnce(u64) -> Result<Option<Vec<u8>>, TreeError>,
    after: impl FnOnce(&[u8]) -> Option<Result<(Vec<u8>, Vec<u8>), TreeError>>,
) -> Result<Option<Cow<'static, [u8]>>, PagedError> {
    if tally.count() < 2 {
        return Ok(None);
    }
    // Half rounded up, so an even cut is taken at once.
    let Some(reached) = reaching(weigh(tally).div_ceil(2))? else {
        return Ok(None);
    };
    Ok(Some(Cow::Owned(match after(&reached).transpose()? {
        Some((next, _)) => next,
        None => reached,
    })))
}

/// The keys of [`Paged`] between two bounds.
#[derive(Debug)]
pub struct PagedRange<'a> {
    /// `None` for an empty or reversed range.
    entries: Option<oleaph_tree::Range<'a>>,
    newest: Version,
}

impl<'a> PagedRange<'a> {
    /// The entries `entries` reads between `start` and `end`, none of
    /// their versions newer than `newest`: none for an empty or reversed
    /// range.
    fn new(
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
        entries: impl FnOnce() -> oleaph_tree::Range<'a>,
    ) -> Self {
        Self {
            entries: super::is_ordered(start, end).then(entries),
            newest,
        }
    }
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
