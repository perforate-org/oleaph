//! Keys kept in pages on disk: a [`Tree`] from each key to its encoded
//! versions.

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::{DecodeError, Order, Reader};
use oleaph_field::FieldError;
use oleaph_graph::{Partitions, Stored as StoredGraph, StoredError};
use oleaph_pages::Pages;
use oleaph_tree::{Checkpointed, Removed, Stored as Kept, Tally, Tree, TreeError};

use super::sweeping::sweep_in_batches;
use super::{Checkpoints, History, Keeping, Keys, Medium, Record, Swept, split};
use crate::state::medium::versions::Stored;
use crate::state::{Footprint, Version, Versions};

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

    /// Keeps `versions` as the versions of `key`.
    fn put(&mut self, key: &[u8], versions: &Versions) -> Result<(), PagedError> {
        let _stored = self.tree.insert(key, &encode(versions)?)?;
        Ok(())
    }

    /// Keeps `versions` as the versions of `key`, or with `None` keeps
    /// none: says whether the key came or went.
    pub(in crate::state) fn set(
        &mut self,
        key: &[u8],
        versions: Option<&Versions>,
    ) -> Result<Shift, PagedError> {
        Ok(match versions {
            Some(versions) => match self.tree.insert(key, &encode(versions)?)? {
                Kept::Added => Shift::Came,
                Kept::Replaced | _ => Shift::Stayed,
            },
            None => match self.tree.remove(key)? {
                Removed::Removed => Shift::Went,
                Removed::Absent | _ => Shift::Stayed,
            },
        })
    }
}

/// What [`Paged::set`] did to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::state) enum Shift {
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
    /// The fields failed.
    #[error(transparent)]
    Fields(#[from] FieldError),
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
pub(super) fn encode(versions: &Versions) -> Result<Vec<u8>, PagedError> {
    let mut bytes = Vec::new();
    versions.encode(&mut bytes).map_err(PagedError::Encode)?;
    Ok(bytes)
}

/// The versions in `bytes`, wherever they come from, none newer than
/// `newest`.
pub(super) fn decode(bytes: &[u8], newest: Version) -> Result<Versions, PagedError> {
    let mut reader = Reader::new(bytes);
    let versions = Versions::decode(&mut reader, newest).map_err(PagedError::Damaged)?;
    reader.finish().map_err(PagedError::Damaged)?;
    Ok(versions)
}

/// The versions this program wrote as `bytes`, none newer than `newest`, to read as far as they
/// are asked for.
pub(super) fn read(bytes: Vec<u8>, newest: Version) -> Result<History<'static>, PagedError> {
    let stored = Stored::new(bytes, newest).map_err(PagedError::Damaged)?;
    Ok(History::from(stored))
}

/// The versions a tree keeps as `bytes`, if it keeps any, none newer than
/// `newest`.
fn versions_in(
    bytes: Option<Vec<u8>>,
    newest: Version,
) -> Result<Option<History<'static>>, PagedError> {
    bytes.map(|bytes| read(bytes, newest)).transpose()
}

impl Keys for Paged {
    type Error = PagedError;
    type Range<'a> = PagedRange<'a>;

    fn versions(&self, key: &[u8], newest: Version) -> Result<Option<History<'_>>, PagedError> {
        versions_in(self.tree.get(key)?, newest)
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, newest, || self.tree.walk(order, start, end))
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

    fn reaching(&self, bytes: u64, _: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        Ok(self.tree.reaching(weigh, bytes)?.map(Cow::Owned))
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

    fn versions(&self, key: &[u8], newest: Version) -> Result<Option<History<'_>>, PagedError> {
        versions_in(self.tree.get(key)?, newest)
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, newest, || self.tree.walk(order, start, end))
    }

    fn count(&self) -> u64 {
        self.tree.len()
    }

    fn footprint(&self, _newest: Version) -> Result<Footprint, PagedError> {
        Ok(Footprint::of_tally(self.tree.tally()))
    }

    fn reaching(&self, bytes: u64, _: Version) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        Ok(self.tree.reaching(weigh, bytes)?.map(Cow::Owned))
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
                Some(bytes) => read(bytes.to_vec(), newest)?.into_owned(),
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
        sweep_in_batches(self, newest, &mut sweep, |pages, key, versions| {
            let _shift = pages.set(key, versions.as_ref())?;
            Ok(())
        })
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        let Some(versions) = self
            .versions(key, newest)?
            .map(History::into_versions)
            .filter(|versions| due(versions))
        else {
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
            entries: crate::command::txn::is_ordered(start, end).then(entries),
            newest,
        }
    }
}

impl<'a> Iterator for PagedRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.entries.as_mut()?.next()?;
        Some(
            entry
                .map_err(PagedError::from)
                .and_then(|(key, bytes)| Ok((Cow::Owned(key), read(bytes, self.newest)?))),
        )
    }
}
