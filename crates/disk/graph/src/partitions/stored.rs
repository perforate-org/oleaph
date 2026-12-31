//! A shard's graph kept on disk: the pages of its tracts in a page
//! space of their own, written at each checkpoint.
//!
//! The graphs are read and changed in memory; a checkpoint writes the pages
//! that changed since the last one, which [`SharedMemory::shares`] tells
//! without reading them, and opening reads them all back. A page that did
//! not change since the newest checkpoint need not stay in memory: its graph
//! finds it there ([`Stored::rest`]). The space is cut into regions of [`REGION_PAGES`]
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
//! [`Pages::stage`]: see [`Stored::stage`].

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Arc;

use lara_graph::OpenError;
use lara_graph::memory::Memory as _;
use oleaph_codec::{DecodeError, Format};
use oleaph_pages::{Freezing, Merged, Merging, PageId, Pages, PagesError, Pinned, Written};

use crate::id::Tract;
use crate::partitions::chunks::Keeping;
use crate::partitions::memory::{Marks, PAGE, Resting, SharedMemory, Slot};
use crate::partitions::sheet::{Layers, Sheet};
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

/// A shard's graph in its page space; see the module's documentation.
#[derive(Debug)]
pub struct Stored {
    pages: Pages,
    placed: BTreeMap<Sheet, (Keeping, Placed)>,
    /// Regions no tract holds, below `end`.
    free: BTreeSet<u32>,
    /// One past the highest region ever held.
    end: u32,
    /// The marks of the memories as the last checkpoint wrote them, once read
    /// or frozen: what the next one writes the changes to.
    checkpointed: BTreeMap<Sheet, Marks>,
    /// Which checkpoint those are of, if of one: the space is at it once it is
    /// staged.
    marked: Option<u64>,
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
        let placed = match pages.checkpointed() {
            None => BTreeMap::new(),
            Some(meta) => decode(meta).map_err(StoredError::Directory)?,
        };
        let held: BTreeSet<u32> = placed
            .values()
            .flat_map(|(_, placed)| placed.regions.iter().copied())
            .collect();
        let end = held.last().map_or(0, |last| last.saturating_add(1));
        let free = (0..end).filter(|region| !held.contains(region)).collect();
        Ok(Self {
            pages,
            placed,
            free,
            end,
            checkpointed: BTreeMap::new(),
            marked: None,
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
        for (&sheet, (keeping, place)) in &self.placed {
            let memory = read(&pinned, place)?;
            match keeping {
                Keeping::Held => held.push((sheet, memory)),
                Keeping::Arriving => partitions.expect_in(sheet, memory)?,
            }
        }
        for (tract, layers) in Layers::of(held) {
            let opened = partitions.open(tract, layers);
            opened.map_err(|source| StoredError::Graph { tract, source })?;
        }
        self.checkpointed = marks(&partitions);
        self.marked = Some(self.pages.seq());
        Ok(partitions)
    }

    /// Has `partitions`, those it holds or a copy of them, find the pages that
    /// did not change since the newest checkpoint in the files of that. Those
    /// of older checkpoints are held no longer for them.
    ///
    /// It does nothing while one is frozen that is not staged.
    ///
    /// # Errors
    ///
    /// When a graph does not open again.
    pub fn rest(&self, partitions: &mut Partitions) -> io::Result<()> {
        self.rest_as(partitions, Resting::InBoth)
    }

    /// As [`Stored::rest`], and those pages leave memory: they come back as
    /// they are read.
    ///
    /// # Errors
    ///
    /// As [`Stored::rest`].
    pub fn rest_alone(&self, partitions: &mut Partitions) -> io::Result<()> {
        self.rest_as(partitions, Resting::InFile)
    }

    fn rest_as(&self, partitions: &mut Partitions, resting: Resting) -> io::Result<()> {
        if self.marked != Some(self.pages.seq()) {
            return Ok(());
        }
        let pinned = Arc::new(self.pages.pinned());
        let slot = |place: &Placed, index| {
            let id = place.page(u32::try_from(index).ok()?)?;
            Some(Slot::Checkpointed(Arc::clone(&pinned), id))
        };
        partitions.moved(|sheet, memory| {
            let place = self.placed.get(&sheet).map(|(_, place)| place);
            if let Some((place, then)) = place.zip(self.checkpointed.get(&sheet)) {
                memory.rest(then, |index| slot(place, index), resting);
            }
            Ok(())
        })
    }

    /// The checkpoint the space is at: 0 before the first.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.pages.seq()
    }

    /// Writes the pages of `partitions` that changed since the last
    /// checkpoint into the space, lets go of the regions of tracts no
    /// longer held, and sets them aside as the next checkpoint, to be
    /// written outside the lock. `None` while the last one frozen is not
    /// settled.
    ///
    /// # Errors
    ///
    /// [`StoredError::Full`] when there is no room for a region, or when a
    /// page cannot be read to be written.
    pub fn freeze(&mut self, partitions: &Partitions) -> Result<Option<Freezing>, StoredError> {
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
            self.write((sheet, keeping), memory, place)?;
        }
        for place in gone.into_values() {
            self.free.extend(place.regions);
        }
        self.checkpointed = marks(partitions);
        let frozen = self.pages.freeze(encode(&self.placed));
        let next = self.pages.seq().checked_add(1);
        self.marked = next.filter(|_| frozen.is_some());
        Ok(frozen)
    }

    /// Makes `written` the newest checkpoint but keeps the one before,
    /// until [`Stored::settle`]: the shard's keys name its
    /// [`Stored::seq`] in their own checkpoint, after which it settles.
    ///
    /// # Errors
    ///
    /// As [`Pages::stage`].
    pub fn stage(&mut self, written: Written) -> Result<(), StoredError> {
        Ok(self.pages.stage(written)?)
    }

    /// Lets go of the checkpoint before a staged one.
    ///
    /// # Errors
    ///
    /// As [`Pages::settle`].
    pub fn settle(&mut self) -> Result<(), StoredError> {
        Ok(self.pages.settle()?)
    }

    /// A merge of the space's files, once enough piled up; see
    /// [`Pages::merging`].
    pub fn merging(&mut self) -> Option<Merging> {
        self.pages.merging()
    }

    /// Installs a merge; see [`Pages::install_merge`].
    ///
    /// # Errors
    ///
    /// As [`Pages::install_merge`].
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), StoredError> {
        Ok(self.pages.install_merge(merged)?)
    }

    /// Writes the pages of `memory`, those of `sheet`, that differ from what
    /// the last checkpoint wrote at `placed` of another or of itself, holding
    /// regions as it grew.
    fn write(
        &mut self,
        (sheet, keeping): (Sheet, Keeping),
        memory: &SharedMemory,
        placed: Option<(Sheet, Placed)>,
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
        let last = last.unwrap_or(&none);
        let result = memory.since(last).try_for_each(|index| {
            let page = u32::try_from(index).map_err(|_| StoredError::Full)?;
            if let (Some(bytes), Some(id)) = (memory.glance(index), place.page(page)) {
                let bytes = Box::<[u8]>::from(bytes.as_ref());
                let bytes = bytes.try_into().map_err(|_| StoredError::Full)?;
                self.pages.replace(id, bytes);
            }
            Ok(())
        });
        place.pages = count;
        drop(self.placed.insert(sheet, (keeping, place)));
        result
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
        let freezing = stored.freeze(&graph).unwrap().unwrap();
        stored.stage(freezing.write().unwrap()).unwrap();
        for (rests, written) in [(true, false), (false, true)] {
            let swap = Arc::new(Swap::new(dir.path()).unwrap());
            let mut graph = graph.clone();
            if rests {
                stored.rest(&mut graph).unwrap();
            }
            // Those looked at of late stay the first time.
            let shed = [(); 2].map(|()| graph.shed(&swap, 0, usize::MAX).unwrap());
            assert!(shed.iter().any(|bytes| *bytes > 0), "some leave memory");
            assert_eq!(swap.size().unwrap() > 0, written, "to a file of the node");
        }
    }
}
