//! The tracts cut into chunks of pages to be sent, and put back
//! together from them.
//!
//! ```text
//! chunk = first vgp u32 | last vgp u32 | layer u8 | pages u32 | first u32 | count u32 | page*count
//! ```
//!
//! `layer` is which of the tract's memories it is of ([`Sheet`]), `pages`
//! how many pages that has, and `first` the first page the chunk carries. The
//! chunks of a memory come in order, from page 0, and so do the memories. A chunk whose pages did not change since
//! the last time it was cut is the same bytes again.

#[cfg(feature = "replica")]
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
#[cfg(feature = "replica")]
use std::io;
use std::num::NonZeroU32;
use std::ops::RangeInclusive;
#[cfg(feature = "replica")]
use std::sync::Arc;

use lara_graph::OpenError;
use lara_graph::memory::{Memory as _, PAGE_SIZE};
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Tract, Vgp};
#[cfg(feature = "replica")]
use crate::partitions::memory::Swap;
use crate::partitions::memory::{PAGE, SharedMemory};
use crate::partitions::sheet::{Checking, Layer, Layers, Sheet};
use crate::partitions::tract::TractGraph;
use crate::partitions::tracts::Tracts;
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
    sheet: Sheet,
    page: u32,
}

impl Mark {
    /// The page `page` of `sheet`.
    pub(crate) const fn new(sheet: Sheet, page: u32) -> Self {
        Self { sheet, page }
    }

    /// The memory it is of.
    pub(crate) const fn sheet(self) -> Sheet {
        self.sheet
    }

    /// Its page.
    #[cfg(feature = "replica")]
    pub(crate) const fn page(self) -> u32 {
        self.page
    }

    /// Its tract.
    #[must_use]
    pub const fn tract(self) -> Tract {
        self.sheet.tract()
    }

    /// Appends `first vgp u32 | last vgp u32 | layer u8 | page u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.sheet.encode(out);
        out.extend_from_slice(&self.page.to_le_bytes());
    }

    /// Reads a mark written by [`Mark::encode`].
    ///
    /// # Errors
    ///
    /// When the input ends early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(Sheet::decode(reader)?, reader.read()?))
    }

    /// Its bytes, whose order is that of the marks.
    #[must_use]
    pub fn in_order(self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes);
        turned(&mut bytes);
        bytes
    }

    /// The mark of the bytes [`Mark::in_order`] gave.
    ///
    /// # Errors
    ///
    /// When `bytes` are not such.
    pub fn from_ordered(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut bytes = bytes.to_vec();
        turned(&mut bytes);
        let mut reader = Reader::new(&bytes);
        let mark = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(mark)
    }
}

/// Turns each number in the bytes of a mark from the least significant byte
/// first to the most, or back.
fn turned(mark: &mut [u8]) {
    let (sheet, page) = mark.split_at_mut(mark.len().min(Sheet::LEN));
    let tract = sheet.chunks_exact_mut(4);
    tract
        .chain(page.chunks_exact_mut(4))
        .for_each(<[u8]>::reverse);
}

/// What a shard makes of a tract put back together from its chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeping {
    /// It holds it: the graph is opened.
    Held,
    /// It is on its way in from another shard, see
    /// [`Partitions::stage`]: pages, and no graph yet.
    Arriving,
}

impl Partitions<SharedMemory> {
    /// The bytes of the graphs held that are in memory.
    #[cfg(feature = "replica")]
    #[must_use]
    pub fn resident(&self) -> u64 {
        let each = self.held.iter().map(TractGraph::resident);
        each.fold(0, u64::saturating_add)
    }

    /// Lets go from memory of up to `most` pages of the graphs held, while
    /// they take more than `room` bytes: how many bytes. They go to `swap`, those
    /// first that were not looked at lately, of the graph that takes the most,
    /// and come back when they are looked at.
    ///
    /// # Errors
    ///
    /// When they cannot be written: they stay then.
    #[cfg(feature = "replica")]
    pub fn shed(&mut self, swap: &Arc<Swap>, room: u64, most: usize) -> io::Result<u64> {
        let over = self.resident().saturating_sub(room).div_ceil(PAGE_BYTES);
        let most = usize::try_from(over).unwrap_or(usize::MAX).min(most);
        if most == 0 {
            return Ok(0);
        }
        let mut shed = 0_usize;
        let mut tracts: Vec<_> = self.held.iter_mut().collect();
        tracts.sort_by_key(|tract| Reverse(tract.resident()));
        for tract in tracts {
            let left = most.saturating_sub(shed);
            if left == 0 {
                break;
            }
            shed = shed.saturating_add(tract.shed(swap, left)?);
        }
        let shed = u64::try_from(shed).unwrap_or(u64::MAX);
        Ok(shed.saturating_mul(PAGE_BYTES))
    }

    /// Has `change` move the pages of each graph held, told which it is.
    ///
    /// # Errors
    ///
    /// When `change` fails: the pages of that graph and of those after it stay
    /// where they were then.
    #[cfg(feature = "replica")]
    pub(crate) fn moved(
        &mut self,
        mut change: impl FnMut(Sheet, &mut SharedMemory) -> io::Result<()>,
    ) -> io::Result<()> {
        for held in self.held.iter_mut() {
            let tract = held.tract();
            held.moved(|layer, memory| change(Sheet::new(tract, layer), memory))?;
        }
        Ok(())
    }

    /// The partitions with vertices held here, ascending, each with the bytes
    /// it takes of its graph's, as its vertices and their edges are of all in
    /// it; and those on their way in, all that come together as the first.
    pub fn footprints(&self) -> impl Iterator<Item = (Vgp, u64)> + '_ {
        let mut footprints = BTreeMap::new();
        for held in self.held.iter() {
            let weights: Vec<_> = held.names().weights().collect();
            let each = weights.iter().map(|(_, of)| *of);
            let sum = each.fold(0_u64, u64::saturating_add);
            // One written afresh takes what it will be the while.
            let all = held.layer(Layer::Own).filter(|_| !held.is_writing());
            let all = all.map_or(sum, SharedMemory::written);
            let mut left = all;
            let mut shares = BTreeMap::new();
            for (vgp, of) in &weights {
                let share = u128::from(all).saturating_mul(u128::from(*of));
                let share = share.checked_div(u128::from(sum)).unwrap_or(0);
                let share = u64::try_from(share).unwrap_or(all);
                left = left.saturating_sub(share);
                let _none = shares.insert(*vgp, share);
            }
            // What is left by rounding, or of vertices all gone.
            let first = weights.first().map(|(first, _)| *first);
            let first = first.unwrap_or_else(|| held.tract().first());
            let share = shares.entry(first).or_default();
            *share = share.saturating_add(left);
            footprints.append(&mut shares);
        }
        for (sheet, memory) in self.arriving.iter() {
            let first = footprints.entry(sheet.tract().first()).or_default();
            *first = first.saturating_add(memory.written());
        }
        footprints.into_iter()
    }

    /// Puts the chunk `chunk` in, as [`Partitions::chunk_after`] cut it,
    /// after the chunks put in before it: a tract is in once its last
    /// page is, kept as `keeping` says, if it lets it be, and checked as
    /// `checking` says if it is held. Hands back its mark.
    ///
    /// # Errors
    ///
    /// As [`Assembly::take`], and [`DecodeError::Invalid`] when the
    /// tract is one `keeping` refuses or is in already, or is to be
    /// held and does not open as a graph.
    pub fn take_chunk(
        &mut self,
        chunk: &[u8],
        checking: Checking,
        keeping: impl FnOnce(Tract) -> Option<Keeping>,
    ) -> Result<Mark, DecodeError> {
        let taken = self.incoming.take(chunk).and_then(|(mark, whole)| {
            whole.map_or(Ok(()), |whole| self.gather(whole, checking, keeping))?;
            Ok(mark)
        });
        if taken.is_err() {
            self.gathered.clear();
        }
        taken
    }

    /// Puts in `memory`, all of `sheet`, and with it the tract, if this is
    /// the last of it.
    fn gather(
        &mut self,
        (sheet, memory): (Sheet, SharedMemory),
        checking: Checking,
        keeping: impl FnOnce(Tract) -> Option<Keeping>,
    ) -> Result<(), DecodeError> {
        match keeping(sheet.tract()).filter(|_| !self.meets(sheet.tract())) {
            Some(Keeping::Held) => {
                let _none = self.gathered.insert(sheet, memory);
                if sheet.layer() != Layer::Own {
                    return Ok(());
                }
                Layers::of(std::mem::take(&mut self.gathered))
                    .into_iter()
                    .try_for_each(|(whole, layers)| self.open(whole, layers, checking))
                    .map_err(|_| DecodeError::Invalid)
            }
            Some(Keeping::Arriving) => self
                .expect_in(sheet, memory)
                .map_err(|_| DecodeError::Invalid),
            None => Err(DecodeError::Invalid),
        }
    }

    /// Whether a tract is part way in from its chunks.
    #[must_use]
    pub fn is_assembling(&self) -> bool {
        !self.incoming.is_idle() || !self.gathered.is_empty()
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

    /// The chunk after `after`, from the first page of the first memory
    /// when it is `None`, with its last page; `None` past the last.
    #[must_use]
    pub fn chunk_after(&self, after: Option<Mark>) -> Option<(Vec<u8>, Mark)> {
        let within = after.and_then(|mark| self.chunk_at(mark.sheet, mark.page.checked_add(1)?));
        within.or_else(|| {
            self.memories()
                .map(|(sheet, _)| sheet)
                .find(|&sheet| after.is_none_or(|mark| sheet > mark.sheet))
                .and_then(|sheet| self.chunk_at(sheet, 0))
        })
    }

    /// The chunk of `sheet` from its page `first` on, with its last page;
    /// `None` past its last.
    fn chunk_at(&self, sheet: Sheet, first: u32) -> Option<(Vec<u8>, Mark)> {
        let (head, memory) = self.head_from(Mark::new(sheet, first))?;
        let bytes = usize::try_from(head.count).ok()?.checked_mul(PAGE)?;
        let mut chunk = Vec::new();
        head.encode(&mut chunk);
        chunk.reserve_exact(bytes);
        for page in first..head.end()? {
            chunk.extend_from_slice(&memory.glance(usize::try_from(page).ok()?)?);
        }
        let last = head.end()?.checked_sub(1)?;
        Some((chunk, Mark::new(sheet, last)))
    }

    /// The head of the chunk that starts at `from`, with the memory it is of;
    /// `None` past the last page of that.
    pub(crate) fn head_from(&self, from: Mark) -> Option<(Head, &SharedMemory)> {
        let memory = self.memory(from.sheet)?;
        let of = u32::try_from(memory.pages()).ok()?;
        let left = NonZeroU32::new(of.checked_sub(from.page)?)?;
        let count = left.get().min(CHUNK_PAGES);
        Some((Head { from, of, count }, memory))
    }

    /// Writes the pages of `chunk`, as [`Self::chunk_after`] cut it at the
    /// shard that holds its tract, over those staged before: the tract is on
    /// its way in. One staged with more pages before starts again, and one
    /// that was cut otherwise then is let go. Hands back the tract.
    ///
    /// # Errors
    ///
    /// When the chunk does not read, or a partition of its tract is held here.
    pub fn stage(&mut self, chunk: &[u8]) -> Result<Tract, DecodeError> {
        let pages = Pages::read(chunk)?;
        let tract = pages.tract();
        if self.meets(tract) {
            return Err(DecodeError::Invalid);
        }
        pages.stage(&mut self.arriving).map(|()| tract)
    }

    /// Whether a partition of `tract` is held here.
    fn meets(&self, tract: Tract) -> bool {
        self.held.among(&tract.vgps()).next().is_some()
    }

    /// The tract whose pages `chunk` carries, if [`Self::stage`] takes it.
    #[must_use]
    pub fn can_stage(&self, chunk: &[u8]) -> Option<Tract> {
        let tract = Pages::read(chunk).ok()?.tract();
        (!self.meets(tract)).then_some(tract)
    }

    /// Whether every tract on its way in opens as a graph, checked whole, and
    /// none has a partition of another, so that [`Self::land`] holds them all.
    #[must_use]
    pub fn can_land(&self) -> bool {
        let mut landed = Tracts::default();
        let staged = Layers::of(self.arriving.0.clone());
        let mut opened = staged.into_iter();
        opened.all(|(tract, layers)| {
            let graph = TractGraph::open(tract, layers, Checking::Whole).ok();
            !self.meets(tract) && graph.is_some_and(|graph| landed.insert(graph).is_ok())
        })
    }

    /// Holds every tract on its way in that opens as a graph.
    pub fn land(&mut self) {
        for (tract, layers) in Layers::of(std::mem::take(&mut self.arriving).0) {
            // One that does not open is left out, on every replica alike:
            // `can_land` said that there is none.
            self.open(tract, layers, Checking::Whole)
                .unwrap_or_default();
        }
    }

    /// Holds `tract`, as `layers` keep it, checked as `checking` says.
    ///
    /// # Errors
    ///
    /// Why it does not open.
    pub(crate) fn open(
        &mut self,
        tract: Tract,
        layers: Layers<SharedMemory>,
        checking: Checking,
    ) -> Result<(), OpenError> {
        let graph = TractGraph::open(tract, layers, checking)?;
        self.held.insert(graph).map_err(|_| OpenError::Corrupt)
    }

    /// Lets go of `tract`, if it is held as it is.
    #[cfg(feature = "replica")]
    pub(crate) fn drop_exactly(&mut self, tract: Tract) {
        if self.held.exactly(tract).is_some() {
            drop(self.held.remove(tract.first()));
        }
    }

    /// Lets go of every tract on its way in.
    pub fn turn_back(&mut self) {
        self.arriving = Arriving::default();
    }

    /// The digest of each chunk of the partitions among `vgps`, held or on
    /// their way in, with where [`Self::chunk_from`] cuts it: `None` while a
    /// graph has others too ([`Self::cut`]), or is written afresh.
    #[must_use]
    pub fn digests(&self, vgps: RangeInclusive<Vgp>) -> Option<Vec<(Mark, [u8; 32])>> {
        let within = |tract: Tract| vgps.contains(&tract.first()) && vgps.contains(&tract.last());
        let mut held = self.held.among(&vgps);
        if held.any(|held| held.is_writing() || !within(held.tract())) {
            return None;
        }
        let here = self.memories().map(|(sheet, _)| sheet);
        let digests = here
            .filter(|sheet| within(sheet.tract()))
            .flat_map(|sheet| {
                let mut page = 0_u32;
                std::iter::from_fn(move || {
                    let (chunk, mark) = self.chunk_at(sheet, page)?;
                    let from = Mark::new(sheet, page);
                    page = mark.page.checked_add(1)?;
                    Some((from, blake3::derive_key(CHUNK, &chunk)))
                })
            })
            .collect();
        Some(digests)
    }

    /// The chunk that starts at `from`, as [`Self::digests`] names it.
    #[must_use]
    pub fn chunk_from(&self, from: Mark) -> Option<Vec<u8>> {
        self.chunk_at(from.sheet, from.page).map(|(chunk, _)| chunk)
    }

    /// The memories of the tracts on their way in, ascending.
    #[cfg(feature = "replica")]
    pub(crate) fn arrivals(&self) -> impl Iterator<Item = (Sheet, &SharedMemory)> {
        self.arriving.iter()
    }

    /// The pages of `sheet`, of a tract held here or on its way in.
    pub(crate) fn memory(&self, sheet: Sheet) -> Option<&SharedMemory> {
        let held = self.held.exactly(sheet.tract());
        held.map_or_else(
            || self.arriving.get(sheet),
            |held| held.layer(sheet.layer()),
        )
    }

    /// Has the tract of `sheet`, whose pages are `memory`, on its way in.
    ///
    /// # Errors
    ///
    /// When `sheet` is on its way in, or one of its partitions held, already.
    pub(crate) fn expect_in(&mut self, sheet: Sheet, memory: SharedMemory) -> Result<(), Error> {
        let held = Error::Held(sheet.tract().first());
        if self.meets(sheet.tract()) {
            return Err(held);
        }
        self.arriving.put(sheet, memory).ok_or(held)
    }

    /// The memories of each tract held here, ascending.
    pub(crate) fn sheets(&self) -> impl Iterator<Item = (Sheet, &SharedMemory)> {
        self.held.iter().flat_map(|held| {
            let layers = held.layers();
            layers.map(|(layer, memory)| (Sheet::new(held.tract(), layer), memory))
        })
    }

    /// The memories of each tract held here or on its way in, ascending.
    pub(crate) fn memories(&self) -> impl Iterator<Item = (Sheet, &SharedMemory)> {
        let mut held = self.sheets().peekable();
        let mut arriving = self.arriving.iter().peekable();
        std::iter::from_fn(move || {
            let first = match (held.peek(), arriving.peek()) {
                (Some((held, _)), Some((arriving, _))) => *held <= *arriving,
                (next, _) => next.is_some(),
            };
            if first { held.next() } else { arriving.next() }
        })
    }
}

/// What a chunk of a tract's pages begins with: which it carries.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Head {
    /// The first page it carries.
    from: Mark,
    /// How many pages the memory has.
    of: u32,
    /// How many it carries.
    count: u32,
}

impl Head {
    /// Appends `first vgp u32 | last vgp u32 | layer u8 | pages u32 | first u32 | count u32`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        self.from.sheet.encode(out);
        for number in [self.of, self.from.page, self.count] {
            out.extend_from_slice(&number.to_le_bytes());
        }
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input is none, or it carries no page, or one the memory has
    /// not.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let sheet = Sheet::decode(reader)?;
        let of = reader.read::<u32>()?;
        let from = Mark::new(sheet, reader.read()?);
        let count = reader.read()?;
        let head = Self { from, of, count };
        let end = head.end().ok_or(DecodeError::Invalid)?;
        if count == 0 || end > of || of.checked_rem(PAGES_PER_GROWTH) != Some(0) {
            return Err(DecodeError::Invalid);
        }
        Ok(head)
    }

    /// The page past the last it carries.
    const fn end(self) -> Option<u32> {
        self.from.page.checked_add(self.count)
    }

    /// The first page it carries.
    #[cfg(feature = "replica")]
    pub(crate) const fn from(self) -> Mark {
        self.from
    }

    /// How many it carries.
    #[cfg(feature = "replica")]
    pub(crate) const fn count(self) -> u32 {
        self.count
    }
}

/// A chunk of a tract's pages, as [`Partitions::chunk_after`] cuts it.
pub(crate) struct Pages<'c> {
    sheet: Sheet,
    /// How many pages the memory has.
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
        let head = Head::decode(&mut reader)?;
        let end = head.end().ok_or(DecodeError::Invalid)?;
        let bytes = usize::try_from(head.count)
            .ok()
            .and_then(|count| count.checked_mul(PAGE))
            .ok_or(DecodeError::Invalid)?;
        let bytes = reader.take(bytes)?;
        reader.finish()?;
        Ok(Self {
            sheet: head.from.sheet,
            of: head.of,
            first: head.from.page,
            end,
            bytes,
        })
    }

    /// Its first page.
    #[cfg(feature = "replica")]
    pub(crate) const fn from(&self) -> Mark {
        Mark::new(self.sheet, self.first)
    }

    /// Its pages, in order, with their numbers.
    #[cfg(feature = "replica")]
    pub(crate) fn each(&self) -> impl Iterator<Item = (u32, &'c [u8])> {
        (self.first..self.end).zip(self.bytes.chunks(PAGE))
    }

    /// The tract it is of.
    const fn tract(&self) -> Tract {
        self.sheet.tract()
    }

    /// Writes its pages over those of its memory in `arriving`, which starts
    /// again if it had more pages. A tract cut otherwise is let go.
    fn stage(&self, arriving: &mut Arriving) -> Result<(), DecodeError> {
        let tract = self.tract();
        let staged = &mut arriving.0;
        staged.retain(|sheet, _| sheet.tract() == tract || !sheet.tract().meets(tract));
        let memory = staged.entry(self.sheet).or_default();
        if self.grow(memory).is_err() {
            *memory = SharedMemory::default();
            self.grow(memory)?;
        }
        self.write(memory);
        Ok(())
    }

    /// Its last page.
    const fn mark(&self) -> Mark {
        Mark::new(self.sheet, self.end.saturating_sub(1))
    }

    /// Writes its pages into `memory`, which has them all.
    fn write(&self, memory: &mut SharedMemory) {
        memory.write(u64::from(self.first).saturating_mul(PAGE_BYTES), self.bytes);
    }

    /// Whether `memory` has as many pages as the one it is of.
    fn is_of(&self, memory: &SharedMemory) -> bool {
        usize::try_from(self.of).is_ok_and(|of| of == memory.pages())
    }

    /// Grows `memory`, of no more pages than the one it is of, to as many.
    fn grow(&self, memory: &mut SharedMemory) -> Result<(), DecodeError> {
        let held = u32::try_from(memory.pages()).map_err(|_| DecodeError::Invalid)?;
        let more = self.of.checked_sub(held).ok_or(DecodeError::Invalid)?;
        let grown = memory.grow(u64::from(more.div_euclid(PAGES_PER_GROWTH)));
        grown.map(drop).map_err(|_| DecodeError::Invalid)
    }
}

/// What a chunk put in: the last page it carries, and a memory whose last
/// page it was, with its pages.
pub type Taken = (Mark, Option<(Sheet, SharedMemory)>);

/// A tract's memory being put back together from its chunks, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assembly {
    incoming: Option<Incoming>,
}

/// The memory whose chunks are coming in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Incoming {
    sheet: Sheet,
    /// The pages in so far.
    filled: u32,
    memory: SharedMemory,
}

impl Assembly {
    /// Whether no memory is part way in.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        self.incoming.is_none()
    }

    /// Takes `chunk` in: the last page it carries, and the memory it is of
    /// once its last page is in.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] or [`DecodeError::Trailing`] for a chunk
    /// that is not whole, and [`DecodeError::Invalid`] for one that does
    /// not follow the chunk before or carries no page; nothing of the
    /// tract stays then.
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
                    sheet: pages.sheet,
                    filled: 0,
                    memory,
                }
            }
            Some(incoming)
                if incoming.sheet == pages.sheet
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
        Ok((pages.mark(), Some((incoming.sheet, incoming.memory))))
    }
}

/// The tracts on their way in from another shard: their pages, as they
/// were there when they were last staged. They are no graphs until they
/// are all as the other shard gives them away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Arriving(BTreeMap<Sheet, SharedMemory>);

impl Arriving {
    /// The pages of `sheet`, if it is on its way in.
    pub(super) fn get(&self, sheet: Sheet) -> Option<&SharedMemory> {
        self.0.get(&sheet)
    }

    /// Each memory with its pages, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Sheet, &SharedMemory)> {
        self.0.iter().map(|(sheet, memory)| (*sheet, memory))
    }

    /// Puts in `sheet`, whose pages are `memory`; `None` when it is in.
    pub(super) fn put(&mut self, sheet: Sheet, memory: SharedMemory) -> Option<()> {
        match self.0.entry(sheet) {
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

    use super::{Layer, Mark, Partitions, SharedMemory, Sheet, Tract, Vgp};
    use crate::change::Change;

    #[test]
    fn a_mark_is_read_as_it_was_written() {
        let tract = Tract::new(Vgp::new(70_000), Vgp::new(70_001)).unwrap();
        let mark = Mark::new(Sheet::new(tract, Layer::Whole), 9);
        let mut written = Vec::new();
        mark.encode(&mut written);
        assert_eq!(written, [0x70, 0x11, 1, 0, 0x71, 0x11, 1, 0, 1, 9, 0, 0, 0]);
        assert_eq!(Mark::decode(&mut Reader::new(&written)), Ok(mark));
        assert!(Mark::decode(&mut Reader::new(&written[..12])).is_err());
    }

    #[test]
    fn a_marks_bytes_sort_as_the_marks_do() {
        let marks: Vec<Mark> = [(1, 2), (1, 256), (255, 255), (256, 300)]
            .into_iter()
            .flat_map(|(first, last)| {
                let tract = Tract::new(Vgp::new(first), Vgp::new(last)).unwrap();
                let sheet = Sheet::new(tract, Layer::Whole);
                [1, 255, 256].map(|page| Mark::new(sheet, page))
            })
            .collect();
        let all: Vec<Vec<u8>> = marks.iter().map(|mark| mark.in_order()).collect();
        assert!(marks.is_sorted() && all.is_sorted(), "{all:?}");
        for (mark, bytes) in marks.iter().zip(&all) {
            assert_eq!(Mark::from_ordered(bytes), Ok(*mark));
            assert!(Mark::from_ordered(&bytes[1..]).is_err());
        }
    }

    #[test]
    fn a_partition_takes_what_its_graph_does() {
        let mut held = Partitions::default();
        let add = |vgp| Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let _one = held.apply(&add(1)).unwrap();
        let takes = |of: &Partitions| of.footprints().map(|(_, bytes)| bytes).sum::<u64>();
        let pages = |of: &Partitions| {
            let memories = of.memories();
            memories.map(|(_, one)| SharedMemory::written(one)).sum()
        };
        assert_eq!(takes(&held), pages(&held));
        let _other = held.apply(&add(5)).unwrap();
        assert_eq!(takes(&held), pages(&held), "with others in it");
        held.cut(Vgp::new(3)).unwrap();
        assert!(takes(&held) < pages(&held), "not what goes with the other");
    }
}
