//! A shard's graph kept on disk: the pages of its tracts in a page
//! space of their own, written at each checkpoint.
//!
//! The graphs are read and changed in memory; a checkpoint writes the pages
//! that changed since the last one, which [`SharedMemory::shares`] tells
//! without reading them, and opening reads them all back. A page that did
//! not change since the newest checkpoint need not stay in memory: its graph
//! finds it there ([`Checkpointed::rest`]). The space is cut into regions of [`REGION_PAGES`]
//! pages; a tract holds as many as its pages fill, in order, and the
//! regions of a tract let go are used again. Where each tract's
//! pages lie is the checkpoint's meta:
//!
//! ```text
//! "OLGD" framed: count u32 | (first vgp u32 | last vgp u32 | layer u8 | held u8 | pages u32 | regions u32 | region u32 * regions) * count
//! ```
//!
//! where `held` is 1 for a tract the shard holds, and 0 for one on its
//! way in from another.
//!
//! The space checkpoints with the shard's keys as one, by
//! [`Install::Staged`]: see [`Stored::stage`].

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem;
use std::ops::{ControlFlow, Range};
use std::path::Path;
use std::sync::Arc;

use lara_graph::OpenError;
use lara_graph::memory::Memory as _;
use oleaph_codec::{DecodeError, Format};
use oleaph_pages::{
    Checkpoint, Install, Listed, Listing, Merged, Merging, PageId, Pages, PagesError, Pinned,
    Replaced,
};

use crate::id::Tract;
use crate::partitions::chunks::Keeping;
use crate::partitions::memory::{Marks, PAGE, Resting, SharedMemory, Slot};
use crate::partitions::sheet::{Checking, Layers, Sheet};
use crate::partitions::{Error, Partitions};

/// Pages a region holds: 1 MiB.
pub const REGION_PAGES: u32 = 256;

/// How many pages one of the graph's growth units holds.
const PAGES_PER_GROWTH: u32 = 16;

const DIRECTORY: Format = Format::new(*b"OLGD", 1);

/// Why a stored graph could not be read or written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoredError {
    /// The page space failed.
    #[error(transparent)]
    Pages(#[from] PagesError),
    /// The checkpoint's meta does not decode.
    #[error("the graph's directory does not decode: {0}")]
    Directory(DecodeError),
    /// The pages of a tract do not open as one.
    #[error("the pages of {tract} do not open: {source}")]
    Graph {
        /// The tract.
        tract: Tract,
        /// Why.
        source: OpenError,
    },
    /// A tract was read twice.
    #[error(transparent)]
    Partitions(#[from] Error),
    /// The space has no room for another region.
    #[error("the graph's page space is full")]
    Full,
}

/// Where a tract's pages lie.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Placed {
    pages: u32,
    /// Oldest first: page `p` is in region `regions[p / REGION_PAGES]`.
    regions: Vec<u32>,
}

impl Placed {
    /// The page in the space that page `page` of the tract is.
    fn page(&self, page: u32) -> Option<PageId> {
        let region = self
            .regions
            .get(usize::try_from(page.div_euclid(REGION_PAGES)).ok()?)?;
        let at = u64::from(*region)
            .checked_mul(u64::from(REGION_PAGES))?
            .checked_add(u64::from(page.rem_euclid(REGION_PAGES)))?;
        Some(PageId::new(at))
    }
}

/// Where the pages of a checkpoint of the graph lie, and what they hold.
#[derive(Debug, Clone, Default)]
struct Layout {
    placed: BTreeMap<Sheet, (Keeping, Placed)>,
    /// Regions no tract holds, below `end`.
    free: BTreeSet<u32>,
    /// One past the highest region ever held.
    end: u32,
    /// The marks of the memories as the checkpoint wrote them, once read or
    /// written: what the next one writes the changes to.
    checkpointed: BTreeMap<Sheet, Marks>,
}

/// A shard's graph in its page space; see the module's documentation.
#[derive(Debug)]
pub struct Stored {
    pages: Pages,
    /// Of the newest checkpoint.
    layout: Arc<Layout>,
}

impl Stored {
    /// Opens the graph in `dir` at its checkpoint `seq`, as the shard's
    /// keys name it (see [`Pages::open_at`]), to be [read](Stored::read).
    ///
    /// # Errors
    ///
    /// When the space cannot be opened at `seq` or read, its directory
    /// does not decode, or a partition's pages do not open.
    pub fn open_at(dir: &Path, seq: u64) -> Result<Self, StoredError> {
        Self::open_pages(Pages::open_at(dir, seq)?)
    }

    /// Opens the graph in `dir` at its newest checkpoint: empty when it
    /// has none.
    ///
    /// # Errors
    ///
    /// As [`Stored::open_at`].
    pub fn open(dir: &Path) -> Result<Self, StoredError> {
        Self::open_pages(Pages::open(dir)?)
    }

    fn open_pages(pages: Pages) -> Result<Self, StoredError> {
        let placed = match pages.checkpoint() {
            None => BTreeMap::new(),
            Some(newest) => decode(newest.meta()).map_err(StoredError::Directory)?,
        };
        let held: BTreeSet<u32> = placed
            .values()
            .flat_map(|(_, placed)| placed.regions.iter().copied())
            .collect();
        let end = held.last().map_or(0, |last| last.saturating_add(1));
        let free = (0..end).filter(|region| !held.contains(region)).collect();
        let layout = Layout {
            placed,
            free,
            end,
            checkpointed: BTreeMap::new(),
        };
        Ok(Self {
            pages,
            layout: Arc::new(layout),
        })
    }

    /// Reads the partitions from the space, as the checkpoint it opened at
    /// holds them, and writes the next checkpoint as changes to them.
    ///
    /// # Errors
    ///
    /// When a page cannot be read, or a partition's pages do not open.
    pub fn read(&mut self) -> Result<Partitions, StoredError> {
        let mut partitions = Partitions::default();
        let mut held = Vec::new();
        // Each page is read once, so none is kept for the next to read it.
        let pinned = self.pages.pinned();
        for (&sheet, (keeping, place)) in &self.layout.placed {
            let memory = read(&pinned, place)?;
            match keeping {
                Keeping::Held => held.push((sheet, memory)),
                Keeping::Arriving => partitions.expect_in(sheet, memory)?,
            }
        }
        for (tract, layers) in Layers::of(held) {
            // A page that is not as it was written was not read.
            let opened = partitions.open(tract, layers, Checking::Header);
            opened.map_err(|source| StoredError::Graph { tract, source })?;
        }
        Arc::make_mut(&mut self.layout).checkpointed = marks(&partitions);
        Ok(partitions)
    }

    /// The pages of the newest checkpoint, held open, for those of the graph
    /// that did not change since to be found there.
    #[must_use]
    pub fn resting(&self) -> Checkpointed {
        Checkpointed {
            pinned: Arc::new(self.pages.pinned()),
            layout: Arc::clone(&self.layout),
            rested: BTreeMap::new(),
        }
    }

    /// The checkpoint the space is at: 0 before the first.
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.pages.checkpoint().map_or(0, Checkpoint::seq)
    }

    /// Sets `partitions` aside as the next checkpoint, to be written outside
    /// any lock on them: it shares their pages, at a cost that does not grow
    /// with what changed. `None` while the last one frozen is not settled.
    pub fn freeze(&mut self, partitions: &Partitions) -> Option<Freezing> {
        Some(Freezing {
            pages: self.pages.freeze(Vec::new())?,
            partitions: partitions.clone(),
            layout: Arc::clone(&self.layout),
        })
    }

    /// Gives up the checkpoint last frozen or staged: what it was to write
    /// goes into the next one. See [`Pages::thaw`].
    pub fn thaw(&mut self) {
        self.pages.thaw();
    }

    /// Goes on where its directory is now that `from` was moved to `to`: see
    /// [`Pages::moved`].
    pub fn moved(&mut self, from: &Path, to: &Path) {
        self.pages.moved(from, to);
    }

    /// Makes `written` the newest checkpoint but keeps the one before,
    /// until [`Stored::settle`]: the shard's keys name its
    /// [`Stored::seq`] in their own checkpoint, after which it settles.
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`] and [`Pages::adopt`].
    pub fn stage(&mut self, written: Written) -> Result<(), StoredError> {
        let staged = self.staging(written)?.write()?;
        Ok(self.staged(staged)?.remove()?)
    }

    /// What [stages](Self::stage) `written`, to be written outside any lock
    /// on the graph and [told back](Self::staged).
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`].
    pub fn staging(&self, written: Written) -> Result<Staging, StoredError> {
        Ok(Staging {
            listing: self.pages.installing(Install::Staged(written.pages))?,
            layout: written.layout,
        })
    }

    /// Goes by the checkpoint `staged`: see [`Pages::listed`].
    ///
    /// # Errors
    ///
    /// As [`Pages::listed`].
    pub fn staged(&mut self, staged: Staged) -> Result<Replaced, StoredError> {
        let replaced = self.pages.listed(staged.listed)?;
        self.layout = staged.layout;
        Ok(replaced)
    }

    /// Lets go of the checkpoint before a staged one.
    ///
    /// # Errors
    ///
    /// As [`Pages::settling`] and [`Pages::adopt`].
    pub fn settle(&mut self) -> Result<(), StoredError> {
        match self.pages.settling()? {
            Some(settling) => Ok(self.pages.adopt(settling)?),
            None => Ok(()),
        }
    }

    /// The list that [settles](Self::settle) it: see [`Pages::settling`].
    ///
    /// # Errors
    ///
    /// As [`Pages::settling`].
    pub fn settling(&self) -> Result<Option<Listing>, StoredError> {
        Ok(self.pages.settling()?)
    }

    /// The list that puts what `merged` wrote in place: see
    /// [`Pages::installing`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`].
    pub fn merged(&self, merged: Merged) -> Result<Listing, StoredError> {
        Ok(self.pages.installing(Install::Merge(merged))?)
    }

    /// Goes by the files of a list that settled a checkpoint or put a merge
    /// in place: see [`Pages::listed`].
    ///
    /// # Errors
    ///
    /// As [`Pages::listed`].
    pub fn listed(&mut self, listed: Listed) -> Result<Replaced, StoredError> {
        Ok(self.pages.listed(listed)?)
    }

    /// A merge of the space's files, once enough piled up; see
    /// [`Pages::merging`].
    pub fn merging(&mut self) -> Option<Merging> {
        self.pages.merging()
    }

    /// How far merges are behind; see [`Pages::strain`].
    #[must_use]
    pub fn strain(&self) -> u32 {
        self.pages.strain()
    }

    /// Installs a merge; see [`Pages::installing`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`] and [`Pages::adopt`].
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), StoredError> {
        let listing = self.pages.installing(Install::Merge(merged))?;
        Ok(self.pages.adopt(listing)?)
    }
}

impl Layout {
    /// Lays `partitions` over what it lays, and lets go of the regions of
    /// tracts no longer held: which pages of the space changed, each with
    /// whose page it is.
    fn lay(&mut self, partitions: &Partitions) -> Result<Changed, StoredError> {
        let gone: Vec<Sheet> = self
            .placed
            .keys()
            .copied()
            .filter(|sheet| partitions.memory(*sheet).is_none())
            .collect();
        let mut gone: BTreeMap<_, _> = gone
            .into_iter()
            .filter_map(|sheet| Some((sheet, self.placed.remove(&sheet)?.1)))
            .collect();
        let mut changed = Changed::new();
        for (sheet, memory) in partitions.memories() {
            let keeping = match partitions.tract(sheet.tract().first()) {
                Some(_) => Keeping::Held,
                None => Keeping::Arriving,
            };
            // One that a tract was cut from lies there already, all but what
            // changed since.
            let place = self.placed.remove(&sheet).map(|(_, place)| (sheet, place));
            let place = place.or_else(|| {
                let was = |of: &Sheet| Some((*of, self.checkpointed.get(of)?));
                let from = memory.nearest(gone.keys().filter_map(was))?;
                Some((from, gone.remove(&from)?))
            });
            self.place((sheet, keeping), memory, place, &mut changed)?;
        }
        for place in gone.into_values() {
            self.free.extend(place.regions);
        }
        self.checkpointed = marks(partitions);
        Ok(changed)
    }

    /// Places `memory`, the pages of `sheet`, where `placed` has those of
    /// another or of itself as the checkpoint wrote them, holding regions as
    /// it grew: `changed` gets those that differ.
    fn place(
        &mut self,
        (sheet, keeping): (Sheet, Keeping),
        memory: &SharedMemory,
        placed: Option<(Sheet, Placed)>,
        changed: &mut Changed,
    ) -> Result<(), StoredError> {
        let count = u32::try_from(memory.pages()).map_err(|_| StoredError::Full)?;
        let (last, place) = placed.unzip();
        let mut place = place.unwrap_or_default();
        let needed =
            usize::try_from(count.div_ceil(REGION_PAGES)).map_err(|_| StoredError::Full)?;
        let spare = needed.min(place.regions.len());
        self.free.extend(place.regions.drain(spare..));
        while place.regions.len() < needed {
            let region = self.hold_region()?;
            place.regions.push(region);
        }
        let none = Marks::default();
        let last = last.and_then(|last| self.checkpointed.get(&last));
        for index in memory.since(last.unwrap_or(&none)) {
            let page = u32::try_from(index).map_err(|_| StoredError::Full)?;
            let id = place.page(page).ok_or(StoredError::Full)?;
            let _none = changed.insert(id, (sheet, index));
        }
        place.pages = count;
        drop(self.placed.insert(sheet, (keeping, place)));
        Ok(())
    }

    /// A free region, or a new one past the end.
    fn hold_region(&mut self) -> Result<u32, StoredError> {
        if let Some(region) = self.free.pop_first() {
            return Ok(region);
        }
        let region = self.end;
        self.end = region.checked_add(1).ok_or(StoredError::Full)?;
        Ok(region)
    }
}

/// Which pages of the space a checkpoint writes, each with the memory it is
/// a page of and which.
type Changed = BTreeMap<PageId, (Sheet, usize)>;

/// A graph set aside, to be written as the next checkpoint: see
/// [`Stored::freeze`].
#[derive(Debug)]
#[must_use = "a graph set aside keeps its pages in memory until it is written"]
pub struct Freezing {
    pages: oleaph_pages::Freezing,
    partitions: Partitions,
    /// Of the checkpoint before.
    layout: Arc<Layout>,
}

impl Freezing {
    /// Writes the pages that changed since the last checkpoint, durably: on
    /// any thread, while the graph goes on.
    ///
    /// # Errors
    ///
    /// [`StoredError::Full`] when there is no room for a region, or when a
    /// file cannot be written.
    pub fn write(self) -> Result<Written, StoredError> {
        let mut layout = Arc::unwrap_or_clone(self.layout);
        let changed = layout.lay(&self.partitions)?;
        let pages = changed.iter().filter_map(|(id, (sheet, index))| {
            let bytes = self.partitions.memory(*sheet)?.glance(*index)?;
            Some((*id, bytes.as_ref().try_into().ok()?))
        });
        Ok(Written {
            pages: self.pages.write_of(encode(&layout.placed), pages)?,
            layout: Arc::new(layout),
        })
    }
}

/// A checkpoint of the graph written, to be [staged](Stored::stage).
#[derive(Debug)]
#[must_use = "a checkpoint counts only once it is staged"]
pub struct Written {
    pages: oleaph_pages::Written,
    layout: Arc<Layout>,
}

/// The list that stages a checkpoint of the graph: see [`Stored::staging`].
#[derive(Debug)]
#[must_use = "a checkpoint is staged once its list is written and told back"]
pub struct Staging {
    listing: Listing,
    layout: Arc<Layout>,
}

impl Staging {
    /// Writes it, durably: see [`Listing::write`].
    ///
    /// # Errors
    ///
    /// As [`Listing::write`].
    pub fn write(self) -> Result<Staged, StoredError> {
        Ok(Staged {
            listed: self.listing.write()?,
            layout: self.layout,
        })
    }
}

/// Such a list written: see [`Stored::staged`].
#[derive(Debug)]
#[must_use = "the graph goes by the checkpoint before until it is told"]
pub struct Staged {
    listed: Listed,
    layout: Arc<Layout>,
}

/// The pages of a checkpoint of the graph, for those that did not change
/// since to be found there: see [`Stored::resting`].
#[derive(Debug)]
pub struct Checkpointed {
    pinned: Arc<Pinned>,
    layout: Arc<Layout>,
    /// How many of the pages of each memory it came to so far, a part at a
    /// time.
    rested: BTreeMap<Sheet, usize>,
}

impl Checkpointed {
    /// Has `partitions`, those the graph holds or a copy of them, find the
    /// pages that did not change since the checkpoint in its files. Those of
    /// older checkpoints are held no longer for them.
    ///
    /// # Errors
    ///
    /// When a graph does not open again.
    pub fn rest(&self, partitions: &mut Partitions) -> io::Result<()> {
        partitions.moved(|sheet, memory| {
            self.lay(sheet, memory, 0..usize::MAX, Resting::InBoth);
            Ok(())
        })
    }

    /// As [`Checkpointed::rest`], and those pages leave memory: they come back
    /// as they are read.
    ///
    /// # Errors
    ///
    /// As [`Checkpointed::rest`].
    pub fn rest_alone(&self, partitions: &mut Partitions) -> io::Result<()> {
        partitions.moved(|sheet, memory| {
            self.lay(sheet, memory, 0..usize::MAX, Resting::InFile);
            Ok(())
        })
    }

    /// As [`Checkpointed::rest`], but of `most` pages at most, past those it
    /// came to before: [`ControlFlow::Break`] once it did all. The graph may
    /// change between.
    ///
    /// # Errors
    ///
    /// As [`Checkpointed::rest`].
    pub fn rest_some(
        &mut self,
        partitions: &mut Partitions,
        most: usize,
    ) -> io::Result<ControlFlow<()>> {
        let mut rested = mem::take(&mut self.rested);
        let mut left = most;
        partitions.moved(|sheet, memory| {
            let from = rested.entry(sheet).or_default();
            let to = from.saturating_add(left).min(memory.pages());
            left = left.saturating_sub(to.saturating_sub(*from));
            self.lay(sheet, memory, *from..to, Resting::InBoth);
            *from = to.max(*from);
            Ok(())
        })?;
        self.rested = rested;
        Ok(if left > 0 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    }

    /// Has those of `pages` of `memory`, that of `sheet`, that did not change
    /// since be found in the files.
    fn lay(&self, sheet: Sheet, memory: &mut SharedMemory, pages: Range<usize>, resting: Resting) {
        let place = self.layout.placed.get(&sheet).map(|(_, place)| place);
        if let Some((place, then)) = place.zip(self.layout.checkpointed.get(&sheet)) {
            let slot = |index| {
                let id = place.page(u32::try_from(index).ok()?)?;
                Some(Slot::Checkpointed(Arc::clone(&self.pinned), id))
            };
            memory.rest(then, pages, slot, resting);
        }
    }
}

/// The marks of each memory of `partitions`.
fn marks(partitions: &Partitions) -> BTreeMap<Sheet, Marks> {
    let memories = partitions.memories();
    memories
        .map(|(sheet, memory)| (sheet, memory.marks()))
        .collect()
}

/// The memory of a tract placed as `place`, read from `pages`.
fn read(pages: &Pinned, place: &Placed) -> Result<SharedMemory, StoredError> {
    let mut memory = SharedMemory::default();
    if place.pages.checked_rem(PAGES_PER_GROWTH) != Some(0) {
        return Err(StoredError::Directory(DecodeError::Invalid));
    }
    let _: u64 = memory
        .grow(u64::from(place.pages.div_euclid(PAGES_PER_GROWTH)))
        .map_err(|_| StoredError::Directory(DecodeError::Invalid))?;
    let mut offset = 0_u64;
    for page in 0..place.pages {
        let id = place
            .page(page)
            .ok_or(StoredError::Directory(DecodeError::Invalid))?;
        memory.write(offset, &pages.read(id)?[..]);
        offset = offset.saturating_add(u64::try_from(PAGE).unwrap_or(u64::MAX));
    }
    Ok(memory)
}

fn encode(placed: &BTreeMap<Sheet, (Keeping, Placed)>) -> Vec<u8> {
    let mut out = Vec::new();
    let count = u32::try_from(placed.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for (sheet, (keeping, place)) in placed {
        sheet.encode(&mut out);
        out.push(match keeping {
            Keeping::Arriving => 0,
            Keeping::Held => 1,
        });
        out.extend_from_slice(&place.pages.to_le_bytes());
        let regions = u32::try_from(place.regions.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&regions.to_le_bytes());
        for region in &place.regions {
            out.extend_from_slice(&region.to_le_bytes());
        }
    }
    DIRECTORY
        .write(Vec::new(), |framed| io::Write::write_all(framed, &out))
        .unwrap_or_default()
}

fn decode(meta: &[u8]) -> Result<BTreeMap<Sheet, (Keeping, Placed)>, DecodeError> {
    let mut reader = DIRECTORY.read(meta)?;
    let count: u32 = reader.read()?;
    let mut placed = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let sheet = Sheet::decode(&mut reader)?;
        let keeping = match reader.read::<u8>()? {
            0 => Keeping::Arriving,
            1 => Keeping::Held,
            _ => return Err(DecodeError::Invalid),
        };
        let pages: u32 = reader.read()?;
        let regions: u32 = reader.read()?;
        let regions = (0..regions)
            .map(|_| reader.read::<u32>())
            .collect::<Result<Vec<_>, _>>()?;
        if regions.len()
            != usize::try_from(pages.div_ceil(REGION_PAGES)).map_err(|_| DecodeError::Invalid)?
        {
            return Err(DecodeError::Invalid);
        }
        if regions.iter().any(|region| !seen.insert(*region)) {
            return Err(DecodeError::Invalid);
        }
        let place = Placed { pages, regions };
        if placed.insert(sheet, (keeping, place)).is_some() {
            return Err(DecodeError::Invalid);
        }
    }
    reader.finish()?;
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Stored;
    use crate::id::Vgp;
    use crate::partitions::memory::Swap;
    use crate::partitions::{Change, Partitions};

    #[test]
    fn what_a_checkpoint_has_is_written_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut stored = Stored::open(dir.path()).unwrap();
        let mut graph = Partitions::default();
        let (vgp, labels) = (Vgp::new(0), Vec::new());
        let _added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
        let freezing = stored.freeze(&graph).unwrap();
        stored.stage(freezing.write().unwrap()).unwrap();
        for (rests, written) in [(true, false), (false, true)] {
            let swap = Arc::new(Swap::new(dir.path()).unwrap());
            let mut graph = graph.clone();
            if rests {
                stored.resting().rest(&mut graph).unwrap();
            }
            // Those looked at of late stay the first time.
            let shed = [(); 2].map(|()| graph.shed(&swap, 0, usize::MAX).unwrap());
            assert!(shed.iter().any(|bytes| *bytes > 0), "some leave memory");
            assert_eq!(swap.size().unwrap() > 0, written, "to a file of the node");
        }
    }
}
