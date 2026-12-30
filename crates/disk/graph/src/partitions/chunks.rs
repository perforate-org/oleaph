//! The partitions cut into chunks of pages to be sent, and put back
//! together from them.
//!
//! ```text
//! chunk = vgp u32 | pages u32 | first u32 | count u32 | page*count
//! ```
//!
//! `pages` is how many pages the partition holds, `first` the first page
//! the chunk carries; a partition's chunks come in order, from page 0, and
//! partitions come in order too. A chunk whose pages did not change since
//! the last time it was cut is the same bytes again.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::RangeInclusive;

use lara_graph::Graph;
use lara_graph::low_level::LowLevel;
use lara_graph::memory::{Memory as _, PAGE_SIZE};
use oleaph_codec::{DecodeError, Reader};

use crate::id::Vgp;
use crate::partitions::memory::{PAGE, SharedMemory};
use crate::partitions::{Error, Partitions};

/// The most pages a chunk carries: 1 MiB.
pub const CHUNK_PAGES: u32 = 256;

/// The context of a chunk's digest.
const CHUNK: &str = "oleaph 2026-12 graph chunk";

/// How many pages one of the graph's growth units holds.
const PAGES_PER_GROWTH: u32 = 16;

/// A page as an offset.
const PAGE_BYTES: u64 = 4096;

// A growth unit of lara-graph is whole pages.
const _: () = assert!(
    PAGE_SIZE == 16 * PAGE_BYTES && PAGE == 4096,
    "a growth unit is 16 pages"
);

/// Where cutting the partitions into chunks got to: the last page of the
/// last chunk cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mark {
    vgp: Vgp,
    page: u32,
}

impl Mark {
    /// The page `page` of partition `vgp`.
    pub(crate) const fn new(vgp: Vgp, page: u32) -> Self {
        Self { vgp, page }
    }

    /// Its page.
    #[cfg(feature = "replica")]
    pub(crate) const fn page(self) -> u32 {
        self.page
    }

    /// Its partition.
    #[must_use]
    pub const fn vgp(self) -> Vgp {
        self.vgp
    }

    /// Appends `vgp u32 | page u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.vgp.encode(out);
        out.extend_from_slice(&self.page.to_le_bytes());
    }

    /// Reads a mark written by [`Mark::encode`].
    ///
    /// # Errors
    ///
    /// When the input ends early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(Vgp::decode(reader)?, reader.read()?))
    }
}

/// What a shard makes of a partition put back together from its chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeping {
    /// It holds it: the graph is opened, checked whole.
    Held,
    /// It is on its way in from another shard, see
    /// [`Partitions::stage`]: pages, and no graph yet.
    Arriving,
}

impl Partitions<SharedMemory> {
    /// The partitions held or on their way in, ascending, each with the
    /// bytes its pages take.
    pub fn footprints(&self) -> impl Iterator<Item = (Vgp, u64)> + '_ {
        self.memories().map(|(vgp, memory)| (vgp, memory.written()))
    }

    /// Puts the chunk `chunk` in, as [`Partitions::chunk_after`] cut it,
    /// after the chunks put in before it: a partition is in once its last
    /// page is, kept as `keeping` says, if it lets it be. Hands back its
    /// mark.
    ///
    /// # Errors
    ///
    /// As [`Assembly::take`], and [`DecodeError::Invalid`] when the
    /// partition is one `keeping` refuses or is in already, or is to be
    /// held and does not open as a graph.
    pub fn take_chunk(
        &mut self,
        chunk: &[u8],
        keeping: impl FnOnce(Vgp) -> Option<Keeping>,
    ) -> Result<Mark, DecodeError> {
        let (mark, whole) = self.incoming.take(chunk)?;
        let Some((vgp, memory)) = whole else {
            return Ok(mark);
        };
        match keeping(vgp) {
            Some(Keeping::Held) => {
                let graph = Graph::open_checked(memory).map_err(|_| DecodeError::Invalid)?;
                self.take(vgp, graph).map_err(|_| DecodeError::Invalid)?;
            }
            Some(Keeping::Arriving) => {
                self.expect_in(vgp, memory)
                    .map_err(|_| DecodeError::Invalid)?;
            }
            None => return Err(DecodeError::Invalid),
        }
        Ok(mark)
    }

    /// Whether a partition is part way in from its chunks.
    #[must_use]
    pub const fn is_assembling(&self) -> bool {
        !self.incoming.is_idle()
    }

    /// How many chunks [`Self::chunk_after`] cuts them into.
    #[must_use]
    pub fn chunk_count(&self) -> u64 {
        self.memories()
            .map(|(_, memory)| {
                u64::try_from(memory.pages())
                    .unwrap_or(u64::MAX)
                    .div_ceil(u64::from(CHUNK_PAGES))
            })
            .fold(0, u64::saturating_add)
    }

    /// The chunk after `after`, from the first page of the first partition
    /// when it is `None`, with its last page; `None` past the last.
    #[must_use]
    pub fn chunk_after(&self, after: Option<Mark>) -> Option<(Vec<u8>, Mark)> {
        let within = after.and_then(|mark| self.chunk_at(mark.vgp, mark.page.checked_add(1)?));
        within.or_else(|| {
            self.memories()
                .map(|(vgp, _)| vgp)
                .find(|&vgp| after.is_none_or(|mark| vgp > mark.vgp))
                .and_then(|vgp| self.chunk_at(vgp, 0))
        })
    }

    /// The chunk of partition `vgp` from its page `first` on, with its last
    /// page; `None` past its last.
    fn chunk_at(&self, vgp: Vgp, first: u32) -> Option<(Vec<u8>, Mark)> {
        let memory = self.memory(vgp)?;
        let pages = u32::try_from(memory.pages()).ok()?;
        let count = pages.checked_sub(first)?.min(CHUNK_PAGES);
        if count == 0 {
            return None;
        }
        let bytes = usize::try_from(count).ok()?.checked_mul(PAGE)?;
        let mut chunk = Vec::with_capacity(bytes.checked_add(16)?);
        vgp.encode(&mut chunk);
        chunk.extend_from_slice(&pages.to_le_bytes());
        chunk.extend_from_slice(&first.to_le_bytes());
        chunk.extend_from_slice(&count.to_le_bytes());
        for page in first..first.checked_add(count)? {
            chunk.extend_from_slice(memory.page(usize::try_from(page).ok()?)?);
        }
        let last = first.checked_add(count)?.checked_sub(1)?;
        Some((chunk, Mark::new(vgp, last)))
    }

    /// Writes the pages of `chunk`, as [`Self::chunk_after`] cut it at the
    /// shard that holds its partition, over those staged before: the
    /// partition is on its way in. One staged with more pages before starts
    /// again. Hands back the partition.
    ///
    /// # Errors
    ///
    /// When the chunk does not read, or its partition is held here.
    pub fn stage(&mut self, chunk: &[u8]) -> Result<Vgp, DecodeError> {
        let pages = Pages::read(chunk)?;
        if self.graph(pages.vgp).is_some() {
            return Err(DecodeError::Invalid);
        }
        let staged = self.arriving.0.entry(pages.vgp).or_default();
        if pages.grow(staged).is_err() {
            *staged = SharedMemory::default();
            pages.grow(staged)?;
        }
        pages.write(staged);
        Ok(pages.vgp)
    }

    /// The partition whose pages `chunk` carries, if [`Self::stage`] takes
    /// it.
    #[must_use]
    pub fn can_stage(&self, chunk: &[u8]) -> Option<Vgp> {
        let pages = Pages::read(chunk).ok()?;
        self.graph(pages.vgp).is_none().then_some(pages.vgp)
    }

    /// Whether every partition on its way in opens as a graph, checked
    /// whole, so that [`Self::land`] holds them all.
    #[must_use]
    pub fn can_land(&self) -> bool {
        let mut staged = self.arriving.iter();
        staged.all(|(_, memory)| Graph::open_checked(memory.clone()).is_ok())
    }

    /// Holds every partition on its way in that opens as a graph.
    pub fn land(&mut self) {
        for (vgp, memory) in std::mem::take(&mut self.arriving).0 {
            // One that does not open is left out, on every replica alike:
            // `can_land` said that there is none.
            if let Ok(graph) = Graph::open_checked(memory) {
                self.take(vgp, graph).unwrap_or_default();
            }
        }
    }

    /// Lets go of every partition on its way in.
    pub fn turn_back(&mut self) {
        self.arriving = Arriving::default();
    }

    /// The digest of each chunk of the partitions among `vgps`, held or on their way in, with where [`Self::chunk_from`] cuts it.
    #[must_use]
    pub fn digests(&self, vgps: RangeInclusive<Vgp>) -> Vec<(Mark, [u8; 32])> {
        let here = self.memories().map(|(vgp, _)| vgp);
        here.filter(|vgp| vgps.contains(vgp))
            .flat_map(|vgp| {
                let mut page = 0_u32;
                std::iter::from_fn(move || {
                    let (chunk, mark) = self.chunk_at(vgp, page)?;
                    let from = Mark::new(vgp, page);
                    page = mark.page.checked_add(1)?;
                    Some((from, blake3::derive_key(CHUNK, &chunk)))
                })
            })
            .collect()
    }

    /// The chunk that starts at `from`, as [`Self::digests`] names it.
    #[must_use]
    pub fn chunk_from(&self, from: Mark) -> Option<Vec<u8>> {
        self.chunk_at(from.vgp, from.page).map(|(chunk, _)| chunk)
    }

    /// The partitions on their way in, ascending, with their pages.
    #[cfg(feature = "replica")]
    pub(crate) fn arrivals(&self) -> impl Iterator<Item = (Vgp, &SharedMemory)> {
        self.arriving.iter()
    }

    /// The pages of `vgp`, held here or on its way in.
    pub(crate) fn memory(&self, vgp: Vgp) -> Option<&SharedMemory> {
        let held = self.graph(vgp).map(|graph| LowLevel::new(graph).memory());
        held.or_else(|| self.arriving.get(vgp))
    }

    /// Has `vgp`, whose pages are `memory`, on its way in.
    ///
    /// # Errors
    ///
    /// When it is on its way in, or held, already.
    pub(crate) fn expect_in(&mut self, vgp: Vgp, memory: SharedMemory) -> Result<(), Error> {
        if self.held.has(vgp) {
            return Err(Error::Held(vgp));
        }
        self.arriving.put(vgp, memory).ok_or(Error::Held(vgp))
    }

    /// The pages of each partition held here or on its way in, ascending.
    pub(crate) fn memories(&self) -> impl Iterator<Item = (Vgp, &SharedMemory)> {
        let mut held = self.held.iter().peekable();
        let mut arriving = self.arriving.iter().peekable();
        std::iter::from_fn(move || {
            let first = match (held.peek(), arriving.peek()) {
                (Some((held, _)), Some((arriving, _))) => *held <= *arriving,
                (next, _) => next.is_some(),
            };
            if first {
                let (vgp, partition) = held.next()?;
                Some((vgp, LowLevel::new(&partition.graph).memory()))
            } else {
                arriving.next()
            }
        })
    }
}

/// A chunk of a partition's pages, as [`Partitions::chunk_after`] cuts it.
pub(crate) struct Pages<'c> {
    vgp: Vgp,
    /// How many pages the partition holds.
    of: u32,
    /// The first page it carries, and the one past its last.
    first: u32,
    end: u32,
    bytes: &'c [u8],
}

impl<'c> Pages<'c> {
    /// Reads `chunk`, whole.
    pub(crate) fn read(chunk: &'c [u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(chunk);
        let vgp = Vgp::decode(&mut reader)?;
        let of = reader.read::<u32>()?;
        let first = reader.read::<u32>()?;
        let count = reader.read::<u32>()?;
        let end = first.checked_add(count).ok_or(DecodeError::Invalid)?;
        if count == 0 || end > of || of.checked_rem(PAGES_PER_GROWTH) != Some(0) {
            return Err(DecodeError::Invalid);
        }
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(PAGE))
            .ok_or(DecodeError::Invalid)?;
        let bytes = reader.take(bytes)?;
        reader.finish()?;
        Ok(Self {
            vgp,
            of,
            first,
            end,
            bytes,
        })
    }

    /// Its first page.
    #[cfg(feature = "replica")]
    pub(crate) const fn from(&self) -> Mark {
        Mark::new(self.vgp, self.first)
    }

    /// How many pages its partition has.
    #[cfg(feature = "replica")]
    pub(crate) const fn of(&self) -> u32 {
        self.of
    }

    /// Its pages, in order, with their numbers.
    #[cfg(feature = "replica")]
    pub(crate) fn each(&self) -> impl Iterator<Item = (u32, &'c [u8])> {
        (self.first..self.end).zip(self.bytes.chunks(PAGE))
    }

    /// Its last page.
    const fn mark(&self) -> Mark {
        Mark::new(self.vgp, self.end.saturating_sub(1))
    }

    /// Writes its pages into `memory`, which has them all.
    fn write(&self, memory: &mut SharedMemory) {
        memory.write(u64::from(self.first).saturating_mul(PAGE_BYTES), self.bytes);
    }

    /// Whether `memory` has as many pages as the partition.
    fn is_of(&self, memory: &SharedMemory) -> bool {
        usize::try_from(self.of).is_ok_and(|of| of == memory.pages())
    }

    /// Grows `memory`, of no more pages than the partition, to as many.
    fn grow(&self, memory: &mut SharedMemory) -> Result<(), DecodeError> {
        let held = u32::try_from(memory.pages()).map_err(|_| DecodeError::Invalid)?;
        let more = self.of.checked_sub(held).ok_or(DecodeError::Invalid)?;
        let grown = memory.grow(u64::from(more.div_euclid(PAGES_PER_GROWTH)));
        grown.map(drop).map_err(|_| DecodeError::Invalid)
    }
}

/// What a chunk put in: the last page it carries, and a partition whose
/// last page it was, with its pages.
pub type Taken = (Mark, Option<(Vgp, SharedMemory)>);

/// A partition being put back together from its chunks, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assembly {
    incoming: Option<Incoming>,
}

/// The partition whose chunks are coming in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Incoming {
    vgp: Vgp,
    /// The pages in so far.
    filled: u32,
    memory: SharedMemory,
}

impl Assembly {
    /// Whether no partition is part way in.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        self.incoming.is_none()
    }

    /// Takes `chunk` in: the last page it carries, and the partition and
    /// its pages once its last page is in.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] or [`DecodeError::Trailing`] for a chunk
    /// that is not whole, and [`DecodeError::Invalid`] for one that does
    /// not follow the chunk before or carries no page; nothing of the
    /// partition stays then.
    pub fn take(&mut self, chunk: &[u8]) -> Result<Taken, DecodeError> {
        let taken = Pages::read(chunk).and_then(|pages| self.take_pages(&pages));
        if taken.is_err() {
            self.incoming = None;
        }
        taken
    }

    fn take_pages(&mut self, pages: &Pages<'_>) -> Result<Taken, DecodeError> {
        let mut incoming = match self.incoming.take() {
            None if pages.first == 0 => {
                let mut memory = SharedMemory::default();
                pages.grow(&mut memory)?;
                Incoming {
                    vgp: pages.vgp,
                    filled: 0,
                    memory,
                }
            }
            Some(incoming)
                if incoming.vgp == pages.vgp
                    && pages.is_of(&incoming.memory)
                    && incoming.filled == pages.first =>
            {
                incoming
            }
            None | Some(_) => return Err(DecodeError::Invalid),
        };
        pages.write(&mut incoming.memory);
        incoming.filled = pages.end;
        if pages.end < pages.of {
            self.incoming = Some(incoming);
            return Ok((pages.mark(), None));
        }
        Ok((pages.mark(), Some((incoming.vgp, incoming.memory))))
    }
}

/// The partitions on their way in from another shard: their pages, as they
/// were there when they were last staged. They are no graphs until they
/// are all as the other shard gives them away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Arriving(BTreeMap<Vgp, SharedMemory>);

impl Arriving {
    /// The pages of `vgp`, if it is on its way in.
    pub(super) fn get(&self, vgp: Vgp) -> Option<&SharedMemory> {
        self.0.get(&vgp)
    }

    /// Each with its pages, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Vgp, &SharedMemory)> {
        self.0.iter().map(|(vgp, memory)| (*vgp, memory))
    }

    /// Puts in `vgp`, whose pages are `memory`; `None` when it is in.
    pub(super) fn put(&mut self, vgp: Vgp, memory: SharedMemory) -> Option<()> {
        match self.0.entry(vgp) {
            Entry::Vacant(place) => {
                let _: &mut SharedMemory = place.insert(memory);
                Some(())
            }
            Entry::Occupied(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{Mark, Vgp};

    #[test]
    fn a_mark_is_read_as_it_was_written() {
        let mark = Mark::new(Vgp::new(70_000), 9);
        let mut written = Vec::new();
        mark.encode(&mut written);
        assert_eq!(written, [0x70, 0x11, 1, 0, 9, 0, 0, 0]);
        assert_eq!(Mark::decode(&mut Reader::new(&written)), Ok(mark));
        assert!(Mark::decode(&mut Reader::new(&written[..7])).is_err());
    }
}
