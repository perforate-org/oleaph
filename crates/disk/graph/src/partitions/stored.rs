//! A shard's graph kept on disk: the pages of its partitions in a page
//! space of their own, written at each checkpoint.
//!
//! The partitions stay in memory, where they are read and changed; a
//! checkpoint writes the pages that changed since the last one, which
//! [`SharedMemory::shares`] tells without reading them, and opening reads
//! them all back. The space is cut into regions of [`REGION_PAGES`]
//! pages; a partition holds as many as its pages fill, in order, and the
//! regions of a partition let go are used again. Where each partition's
//! pages lie is the checkpoint's meta:
//!
//! ```text
//! "OLGD" framed: count u32 | (vgp u16 | held u8 | pages u32 | regions u32 | region u32 * regions) * count
//! ```
//!
//! where `held` is 1 for a partition the shard holds, and 0 for one on its
//! way in from another.
//!
//! The space checkpoints with the shard's keys as one, by
//! [`Pages::stage`]: see [`Stored::stage`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lara_graph::memory::Memory as _;
use lara_graph::{Graph, OpenError};
use oleaph_codec::{DecodeError, Format};
use oleaph_pages::{Freezing, Merged, Merging, PageId, Pages, PagesError, Written};

use crate::id::Vgp;
use crate::partitions::chunks::Keeping;
use crate::partitions::memory::{PAGE, SharedMemory};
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
    /// A partition's pages do not open as a graph.
    #[error("the pages of partition {vgp} do not open: {source}")]
    Graph {
        /// The partition.
        vgp: Vgp,
        /// Why.
        source: OpenError,
    },
    /// A partition was read twice.
    #[error(transparent)]
    Partitions(#[from] Error),
    /// The space has no room for another region.
    #[error("the graph's page space is full")]
    Full,
}

/// Where a partition's pages lie.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Placed {
    pages: u32,
    /// Oldest first: page `p` is in region `regions[p / REGION_PAGES]`.
    regions: Vec<u32>,
}

impl Placed {
    /// The page in the space that page `page` of the partition is.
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
    placed: BTreeMap<Vgp, (Keeping, Placed)>,
    /// Regions no partition holds, below `end`.
    free: BTreeSet<u32>,
    /// One past the highest region ever held.
    end: u32,
    /// The partitions as the last checkpoint wrote them, once read or
    /// frozen: what the next one writes the changes to.
    checkpointed: Partitions,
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
            checkpointed: Partitions::default(),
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
        for (&vgp, (keeping, place)) in &self.placed {
            let memory = read(&self.pages, place)?;
            match keeping {
                Keeping::Held => {
                    let graph = Graph::open_checked(memory)
                        .map_err(|source| StoredError::Graph { vgp, source })?;
                    partitions.take(vgp, graph)?;
                }
                Keeping::Arriving => partitions.expect_in(vgp, memory)?,
            }
        }
        self.checkpointed = partitions.clone();
        Ok(partitions)
    }

    /// The checkpoint the space is at: 0 before the first.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.pages.seq()
    }

    /// Writes the pages of `partitions` that changed since the last
    /// checkpoint into the space, lets go of the regions of partitions no
    /// longer held, and sets them aside as the next checkpoint, to be
    /// written outside the lock. `None` while the last one frozen is not
    /// settled.
    ///
    /// # Errors
    ///
    /// [`StoredError::Full`] when there is no room for a region, or when a
    /// page cannot be read to be written.
    pub fn freeze(&mut self, partitions: &Partitions) -> Result<Option<Freezing>, StoredError> {
        let gone: Vec<Vgp> = self
            .placed
            .keys()
            .copied()
            .filter(|vgp| partitions.memory(*vgp).is_none())
            .collect();
        for vgp in gone {
            if let Some((_, place)) = self.placed.remove(&vgp) {
                self.free.extend(place.regions);
            }
        }
        for (vgp, memory) in partitions.memories() {
            let keeping = match partitions.graph(vgp) {
                Some(_) => Keeping::Held,
                None => Keeping::Arriving,
            };
            self.write(vgp, keeping, memory)?;
        }
        self.checkpointed = partitions.clone();
        Ok(self.pages.freeze(encode(&self.placed)))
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

    /// Writes the pages of `memory`, partition `vgp`'s, that differ from
    /// what the last checkpoint wrote, holding regions as it grew.
    fn write(
        &mut self,
        vgp: Vgp,
        keeping: Keeping,
        memory: &SharedMemory,
    ) -> Result<(), StoredError> {
        let count = u32::try_from(memory.pages()).map_err(|_| StoredError::Full)?;
        let mut place = self
            .placed
            .remove(&vgp)
            .map_or_else(Placed::default, |(_, place)| place);
        let needed =
            usize::try_from(count.div_ceil(REGION_PAGES)).map_err(|_| StoredError::Full)?;
        while place.regions.len() < needed {
            let region = self.hold_region()?;
            place.regions.push(region);
        }
        let last = self.checkpointed.memory(vgp);
        let result = (0..count).try_for_each(|page| {
            let index = usize::try_from(page).map_err(|_| StoredError::Full)?;
            if last.is_some_and(|last| last.shares(memory, index)) {
                return Ok(());
            }
            let (Some(bytes), Some(id)) = (memory.page(index), place.page(page)) else {
                return Ok(());
            };
            self.pages.write(id)?.copy_from_slice(bytes);
            Ok(())
        });
        place.pages = count;
        drop(self.placed.insert(vgp, (keeping, place)));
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

/// The memory of a partition placed as `place`, read from `pages`.
fn read(pages: &Pages, place: &Placed) -> Result<SharedMemory, StoredError> {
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

fn encode(placed: &BTreeMap<Vgp, (Keeping, Placed)>) -> Vec<u8> {
    let mut out = Vec::new();
    let count = u32::try_from(placed.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for (vgp, (keeping, place)) in placed {
        out.extend_from_slice(&vgp.get().to_le_bytes());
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
        .write(Vec::new(), |framed| std::io::Write::write_all(framed, &out))
        .unwrap_or_default()
}

fn decode(meta: &[u8]) -> Result<BTreeMap<Vgp, (Keeping, Placed)>, DecodeError> {
    let mut reader = DIRECTORY.read(meta)?;
    let count: u32 = reader.read()?;
    let mut placed = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let vgp = Vgp::new(reader.read()?);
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
        if placed.insert(vgp, (keeping, place)).is_some() {
            return Err(DecodeError::Invalid);
        }
    }
    reader.finish()?;
    Ok(placed)
}
