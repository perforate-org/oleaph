//! Keys kept in pages on disk: a [`Tree`] from each key to its encoded
//! versions.

use std::borrow::Cow;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::{DecodeError, Order, Reader};
use oleaph_cow::Weight;
use oleaph_field::FieldError;
use oleaph_graph::{Partitions, Stored as StoredGraph, StoredError};
use oleaph_pages::{Pages, PagesError};
use oleaph_tree::{Change, Checkpointed, Life, Tally, Tree, TreeError, Upkeep, Value, Values};

use super::checkpoints::GRAPH;
use super::sweeping::sweep_in_batches;
use super::{
    Checkpoints, Depth, DueKey, History, Keeping, Keys, Laid, Measure, Medium, Record, Swept, split,
};
use crate::command::txn::is_ordered;
use crate::state::medium::versions::{Front, Stored};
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
    /// `None` in a copy, which takes no checkpoint.
    graph: Option<StoredGraph>,
}

impl Paged {
    /// The keys kept in the pages in `dir`, and their graph, as of their
    /// newest checkpoint; none in a new `dir`.
    ///
    /// # Errors
    ///
    /// When the pages cannot be read, or the keys' checkpoint names no
    /// checkpoint of the graph that the graph's pages hold.
    pub fn open(dir: &Path) -> Result<Self, PagedError> {
        Self::over(Pages::open(dir), dir)
    }

    /// As [`Self::open`], to be filled with many keys before it is opened to
    /// be read and written: see [`Pages::fill`].
    ///
    /// # Errors
    ///
    /// Those of [`Self::open`].
    pub fn fill(dir: &Path) -> Result<Self, PagedError> {
        Self::over(Pages::fill(dir), dir)
    }

    /// The keys kept in `pages`, which are those in `dir`.
    fn over(pages: Result<Pages, PagesError>, dir: &Path) -> Result<Self, PagedError> {
        let tree = Tree::open(pages.map_err(TreeError::from)?)?;
        let seq = match tree.checkpointed() {
            None => 0,
            Some(meta) => split(meta).ok_or(PagedError::Unpaired)?.1,
        };
        let graph = StoredGraph::open_at(&dir.join(GRAPH), seq)?;
        Ok(Self {
            tree,
            graph: Some(graph),
        })
    }

    /// A copy that shares its keys and goes on apart from it in memory
    /// alone, at a cost that does not grow with them: it takes no
    /// checkpoint and has no graph beside it.
    #[must_use]
    pub fn share(&self) -> Self {
        Self {
            tree: self.tree.share(),
            graph: None,
        }
    }

    /// Holds the keys of `copy`, a [copy](Self::share) of it taken since it
    /// last changed or was checkpointed, as `copy` went on; its graph stays.
    /// A copy of the keys as they were comes back.
    pub(super) fn take_over(&mut self, copy: Self) -> Result<Self, PagedError> {
        Ok(Self {
            tree: self.tree.take_over(copy.tree)?,
            graph: None,
        })
    }

    /// How many bytes of its pages it keeps in memory, to read them again.
    pub(super) fn cached(&self) -> u64 {
        self.tree.cached()
    }

    /// Keeps no more than `most` bytes of them from now on.
    pub(super) fn cache_at_most(&mut self, most: u64) {
        self.tree.cache_at_most(most);
    }

    /// Keeps `versions` as the versions of `key`.
    fn put(&mut self, key: &[u8], versions: &Versions) -> Result<(), PagedError> {
        let _stored = self.tree.update(key, |_| whole(versions))?;
        Ok(())
    }

    /// What its keys between two bounds weigh, by the tallies of its tree.
    pub(super) fn weigh(
        &self,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Result<Weight, PagedError> {
        Ok(weight(self.tree.tally_between(start, end)?))
    }

    /// The first key with which its keys up to it measure `target`, by the
    /// same tallies.
    pub(super) fn reaching_by(
        &self,
        measure: Measure,
        target: u64,
    ) -> Result<Option<Vec<u8>>, PagedError> {
        let measured = |tally| measure.of(weight(tally));
        Ok(self.tree.reaching(measured, target)?)
    }

    /// Keeps `versions` as the versions of `key`, or with `None` keeps
    /// none.
    pub(in crate::state) fn set(
        &mut self,
        key: &[u8],
        versions: Option<&Versions>,
    ) -> Result<(), PagedError> {
        match versions {
            Some(versions) => self.put(key, versions)?,
            None => {
                let _removed = self.tree.remove(key)?;
            }
        }
        Ok(())
    }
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

impl PagedError {
    /// Whether the disk lost what was written to it, as far as this tells.
    #[must_use]
    pub fn is_loss(&self) -> bool {
        match self {
            Self::Tree(error) => error.is_loss(),
            Self::Fields(error) => error.is_loss(),
            Self::Graph(error) => matches!(error, StoredError::Pages(error) if error.is_loss()),
            Self::Damaged(_) | Self::Encode(_) | Self::Unpaired => false,
        }
    }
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

/// `versions` in place of all a tree keeps for a key.
fn whole(versions: &Versions) -> Result<Change, PagedError> {
    let change = Change::whole(encode(versions)?);
    Ok(change
        .being(life(versions.value()))
        .needing(upkeep(versions.due())))
}

/// Whether a key whose last version wrote `last` holds something: a tree
/// then counts it as live.
const fn life(last: Option<&[u8]>) -> Life {
    match last {
        Some(_) => Life::Live,
        None => Life::Dead,
    }
}

/// Whether a key whose versions are due at `due` has some to forget once a
/// horizon comes there: a tree then counts it as due.
const fn upkeep(due: Option<Version>) -> Upkeep {
    match due {
        Some(_) => Upkeep::Due,
        None => Upkeep::None,
    }
}

/// What puts `version`, which wrote `wrote`, over the versions a tree keeps as
/// `value`, if it keeps any, and the horizon they are due at then, if it is
/// another than before. `told` hears the newest value before.
fn laid_over(
    value: Option<&mut Value<'_>>,
    (version, wrote): (Version, Option<&[u8]>),
    told: impl FnOnce(Option<&[u8]>),
) -> Result<(Change, Option<Version>), PagedError> {
    let Some(value) = value else {
        told(None);
        let mut versions = Versions::default();
        versions.write(version, wrote.map(Box::from));
        return Ok((whole(&versions)?, versions.due()));
    };
    let front = Front::read(front_of(value)?).map_err(PagedError::Damaged)?;
    told(front.value());
    if front.newest() < version {
        let (first, put) = front.under(version, wrote).map_err(PagedError::Encode)?;
        return Ok((
            // The one before is to be forgotten.
            Change::front(first, put)
                .being(life(wrote))
                .needing(Upkeep::Due),
            front.due_under(version),
        ));
    }
    // A batch that writes a key twice keeps the last write alone.
    let mut versions = all_of(value, version)?;
    let before = versions.due();
    versions.write(version, wrote.map(Box::from));
    let due = versions.due().filter(|after| before != Some(*after));
    Ok((whole(&versions)?, due))
}

/// The versions this program wrote as `bytes`, none newer than `newest`, to read as far as they
/// are asked for.
pub(super) fn read(bytes: Vec<u8>, newest: Version) -> Result<History<'static>, PagedError> {
    let stored = Stored::new(bytes, newest).map_err(PagedError::Damaged)?;
    Ok(History::from(stored))
}

/// The versions a tree keeps as `value`, as far back as `depth` goes: the
/// last one alone when no more is needed, without the pages that hold the
/// others being read.
fn read_back(mut value: Value<'_>, depth: Depth) -> Result<History<'static>, PagedError> {
    let front = front_of(&mut value)?;
    let last = Stored::last(front, depth.newest()).map_err(PagedError::Damaged)?;
    if depth.needs_only(last.newest()) {
        return Ok(History::from(last));
    }
    read(value.into_bytes()?, depth.newest())
}

/// The bytes at the front of `value` that hold the last version.
fn front_of<'v>(value: &'v mut Value<'_>) -> Result<&'v [u8], PagedError> {
    let len = Front::len(value.front(Front::HEAD)?).map_err(PagedError::Damaged)?;
    Ok(value.front(len)?)
}

/// All the versions a tree keeps as `value`, none newer than `newest`.
fn all_of(value: &mut Value<'_>, newest: Version) -> Result<Versions, PagedError> {
    let bytes = value.front(value.len())?.to_vec();
    Ok(read(bytes, newest)?.into_owned())
}

impl Keys for Paged {
    type Error = PagedError;
    type Range<'a> = PagedRange<'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        let value = self.tree.value(key)?;
        value.map(|value| read_back(value, depth)).transpose()
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, depth, || self.tree.walk(order, start, end))
    }

    fn count(&self) -> u64 {
        self.tree.len()
    }

    /// Found down two paths of its tree at most: what it holds of a key is
    /// no newer than `newest`, so the live keys are those to look among.
    fn first_holding(
        &self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        _: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, PagedError> {
        if !is_ordered(start, end) {
            return Ok(None);
        }
        let mut live = self.tree.walk(order, start, end).live().values();
        Ok(live.next().transpose()?.map(|(key, _)| Cow::Owned(key)))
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

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, PagedError> {
        let value = self.tree.value(key)?;
        value.map(|value| read_back(value, depth)).transpose()
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> PagedRange<'a> {
        PagedRange::new(start, end, depth, || self.tree.walk(order, start, end))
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
        let _stored = self.tree.update(key, |value| {
            let mut versions = match value {
                Some(value) => all_of(value, newest)?,
                None => Versions::default(),
            };
            change(&mut versions);
            whole(&versions)
        })?;
        Ok(())
    }

    fn set_all(
        &mut self,
        _newest: Version,
        run: impl Iterator<Item = (Vec<u8>, Versions)>,
    ) -> Result<(), PagedError> {
        self.tree
            .update_all(run.map(|(key, versions)| Ok((key, whole(&versions)?))))
    }

    fn overlay(
        &mut self,
        key: &[u8],
        (version, wrote): (Version, Option<&[u8]>),
        told: impl FnOnce(Option<&[u8]>),
    ) -> Result<Laid, PagedError> {
        let mut due = None;
        let _stored = self.tree.update(key, |value| {
            let (change, at) = laid_over(value, (version, wrote), told)?;
            due = at;
            Ok::<_, PagedError>(change)
        })?;
        Ok(Laid::Over(due))
    }

    fn sweep(
        &mut self,
        newest: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), PagedError> {
        sweep_in_batches(self, newest, &mut sweep, |pages, key, versions| {
            pages.set(key, versions.as_ref())
        })
    }

    /// Its tree counts them, so it reads the pages that hold some and no
    /// others.
    fn listed(&self) -> Result<Option<Vec<DueKey>>, PagedError> {
        let all = self.tree.range(Bound::Unbounded, Bound::Unbounded);
        let mut listed = Vec::new();
        for read in all.due() {
            let (key, value) = read?;
            listed.extend(Stored::due(&value).map(|at| (key, at)));
        }
        Ok(Some(listed))
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, PagedError> {
        let Some(versions) = self
            .versions(key, Depth::whole(newest))?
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

    fn checkpoints(&mut self) -> Option<Checkpoints<'_>> {
        let graph = self.graph.as_mut()?;
        Some(Checkpoints::new(self.tree.checkpoints(), graph))
    }

    fn checkpointed(&self) -> Option<&[u8]> {
        Some(split(self.tree.checkpointed()?)?.0)
    }

    fn read_graph(&mut self) -> Result<Option<Partitions>, PagedError> {
        Ok(self.graph.as_mut().map(StoredGraph::read).transpose()?)
    }

    fn checkpointed_keys(&self) -> Result<Option<Checkpointed>, TreeError> {
        self.tree.checkpointed_tree()
    }
}

/// What the entries of `tally` weigh, as keys in memory do.
fn weight(tally: Tally) -> Weight {
    Weight::from([tally.count(), tally.live(), weigh(tally)])
}

/// Weighs a tally of a tree's entries as their [`Footprint`].
const fn weigh(tally: Tally) -> u64 {
    Footprint::of_tally(tally).bytes()
}

/// The keys of [`Paged`] between two bounds.
#[derive(Debug)]
pub struct PagedRange<'a> {
    /// `None` for an empty or reversed range.
    entries: Option<Values<'a>>,
    depth: Depth,
}

impl<'a> PagedRange<'a> {
    /// The entries `entries` reads between `start` and `end`, with their
    /// versions as far back as `depth` goes: none for an empty or reversed
    /// range.
    fn new(
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        depth: Depth,
        entries: impl FnOnce() -> oleaph_tree::Range<'a>,
    ) -> Self {
        Self {
            entries: is_ordered(start, end).then(|| entries().values()),
            depth,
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
                .and_then(|(key, value)| Ok((Cow::Owned(key), read_back(value, self.depth)?))),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oleaph_graph::Partitions;
    use oleaph_tree::Upkeep;

    use super::{Change, Front, Keys as _, Medium as _, Paged, PagedError, encode, laid_over};
    use crate::state::{Depth, Version, Versions};

    #[test]
    fn a_later_write_leaves_the_versions_before_it_where_they_lie() {
        let dir = tempfile::tempdir().unwrap();
        let mut pages = Paged::open(dir.path()).unwrap();
        let [first, later] = [1, 2].map(Version::new);
        let mut before = Versions::default();
        before.write(first, Some(Box::from([1; 100])));
        pages.put(b"key", &before).unwrap();

        let row = (later, Some([2; 100].as_slice()));
        let bytes = encode(&before).unwrap();
        let (count, put) = Front::read(&bytes).unwrap().under(row.0, row.1).unwrap();
        let mut value = pages.tree.value(b"key").unwrap().unwrap();
        let (change, due) = laid_over(Some(&mut value), row, |_| {}).unwrap();
        let front = Change::front(count, put).needing(Upkeep::Due);
        assert_eq!(change, front, "the front alone goes");
        assert_eq!(due, Some(later), "the first is due from then on");

        let _laid = pages.overlay(b"key", row, |_| {}).unwrap();
        let last = pages.versions(b"key", Depth::last(later)).unwrap();
        assert_eq!(last.unwrap().value(), row.1, "it is the last one");
    }

    /// Whether the keys were folded into a base after two checkpoints of the
    /// pages that `opened` gives.
    fn folds(opened: impl Fn(&Path) -> Result<Paged, PagedError>) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let mut pages = opened(dir.path()).unwrap();
        for version in [1, 2].map(Version::new) {
            let mut versions = Versions::default();
            versions.write(version, Some(Box::from([1; 100])));
            pages.put(b"key", &versions).unwrap();
            let mut checkpoints = pages.checkpoints().unwrap();
            let freezing = checkpoints.freeze(Vec::new(), &Partitions::default());
            let written = freezing.unwrap().unwrap().write().unwrap();
            checkpoints.install(written).unwrap();
            if let Some(merging) = checkpoints.merging() {
                checkpoints.install_merge(merging.write().unwrap()).unwrap();
            }
        }
        let mut names = dir.path().read_dir().unwrap();
        names.any(|entry| entry.unwrap().path().extension() == Some("base".as_ref()))
    }

    #[test]
    fn pages_are_behind_once_their_keys_or_their_graph_are() {
        let dir = tempfile::tempdir().unwrap();
        let mut pages = Paged::open(dir.path()).unwrap();
        let mut checkpoints = pages.checkpoints().unwrap();
        for _ in 0..36 {
            let freezing = checkpoints.freeze(Vec::new(), &Partitions::default());
            let written = freezing.unwrap().unwrap().write().unwrap();
            checkpoints.install(written).unwrap();
        }
        assert_eq!(checkpoints.strain(), 500, "36 files, where 24 are many");
    }

    #[test]
    fn keys_that_are_filled_in_are_not_folded_meanwhile() {
        assert!(folds(Paged::open));
        assert!(!folds(Paged::fill));
    }

    #[test]
    fn an_error_that_no_loss_explains_is_none() {
        assert!(!PagedError::Unpaired.is_loss());
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert!(!PagedError::Encode(full).is_loss());
    }
}
