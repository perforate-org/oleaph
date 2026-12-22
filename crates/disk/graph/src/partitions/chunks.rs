//! The partitions cut into chunks of pages to be sent, and put back
//! together from them.
//!
//! ```text
//! chunk = vgp u16 | pages u32 | first u32 | count u32 | page*count
//! ```
//!
//! `pages` is how many pages the partition holds, `first` the first page
//! the chunk carries; a partition's chunks come in order, from page 0, and
//! partitions come in order too. A chunk whose pages did not change since
//! the last time it was cut is the same bytes again.

use lara_graph::Graph;
use lara_graph::low_level::LowLevel;
use lara_graph::memory::{Memory as _, PAGE_SIZE};
use oleaph_codec::{DecodeError, Reader};

use crate::id::Vgp;
use crate::memory::{PAGE, SharedMemory};
use crate::partitions::Partitions;

/// The most pages a chunk carries: 1 MiB.
pub const CHUNK_PAGES: u32 = 256;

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
    /// The last page `page` of partition `vgp`.
    const fn new(vgp: Vgp, page: u32) -> Self {
        Self { vgp, page }
    }
}

impl Partitions<SharedMemory> {
    /// The partitions held, ascending, each with the bytes its graph takes.
    pub fn footprints(&self) -> impl Iterator<Item = (Vgp, u64)> + '_ {
        self.held()
            .filter_map(|vgp| Some((vgp, LowLevel::new(self.graph(vgp)?).memory().written())))
    }

    /// Puts the chunk `chunk` in, as [`Partitions::chunk_after`] cut it,
    /// after the chunks put in before it: a partition is held once its
    /// last page is in, opened and checked whole, if `holds` lets it be.
    /// Hands back its mark.
    ///
    /// # Errors
    ///
    /// As [`Assembly::take`], and [`DecodeError::Invalid`] when the
    /// partition is one `holds` refuses or is held already.
    pub fn take_chunk(
        &mut self,
        chunk: &[u8],
        holds: impl FnOnce(Vgp) -> bool,
    ) -> Result<Mark, DecodeError> {
        let (mark, whole) = self.incoming.take(chunk)?;
        if let Some((vgp, graph)) = whole {
            if !holds(vgp) {
                return Err(DecodeError::Invalid);
            }
            self.take(vgp, graph).map_err(|_| DecodeError::Invalid)?;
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
        self.held()
            .filter_map(|vgp| self.graph(vgp))
            .map(|graph| {
                u64::try_from(LowLevel::new(graph).memory().pages())
                    .unwrap_or(u64::MAX)
                    .div_ceil(u64::from(CHUNK_PAGES))
            })
            .fold(0, u64::saturating_add)
    }

    /// The chunk after `after`, from the first page of the first partition
    /// when it is `None`, with its last page; `None` past the last.
    #[must_use]
    pub fn chunk_after(&self, after: Option<Mark>) -> Option<(Vec<u8>, Mark)> {
        let next = |vgp: Vgp, first: u32| -> Option<(Vec<u8>, Mark)> {
            let memory = LowLevel::new(self.graph(vgp)?).memory();
            let pages = u32::try_from(memory.pages()).ok()?;
            let count = pages.checked_sub(first)?.min(CHUNK_PAGES);
            if count == 0 {
                return None;
            }
            let mut chunk = Vec::with_capacity(
                usize::try_from(count)
                    .ok()?
                    .checked_mul(PAGE)?
                    .checked_add(14)?,
            );
            chunk.extend_from_slice(&vgp.get().to_le_bytes());
            chunk.extend_from_slice(&pages.to_le_bytes());
            chunk.extend_from_slice(&first.to_le_bytes());
            chunk.extend_from_slice(&count.to_le_bytes());
            for page in first..first.checked_add(count)? {
                chunk.extend_from_slice(memory.page(usize::try_from(page).ok()?)?);
            }
            Some((
                chunk,
                Mark::new(vgp, first.checked_add(count)?.checked_sub(1)?),
            ))
        };
        let within = after.and_then(|mark| next(mark.vgp, mark.page.checked_add(1)?));
        within.or_else(|| {
            self.held()
                .find(|&vgp| after.is_none_or(|mark| vgp > mark.vgp))
                .and_then(|vgp| next(vgp, 0))
        })
    }
}

/// What a chunk put in: the last page it carries, and a partition whose
/// last page it was, with its graph.
pub type Taken = (Mark, Option<(Vgp, Graph<SharedMemory>)>);

/// A partition being put back together from its chunks, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assembly {
    incoming: Option<Incoming>,
}

/// The partition whose chunks are coming in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Incoming {
    vgp: Vgp,
    pages: u32,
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
    /// its graph once its last page is in, opened and checked whole.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] or [`DecodeError::Trailing`] for a chunk
    /// that is not whole, and [`DecodeError::Invalid`] for one that does
    /// not follow the chunk before, carries no page, or ends a partition
    /// whose graph does not check; nothing of the partition stays then.
    pub fn take(&mut self, chunk: &[u8]) -> Result<Taken, DecodeError> {
        let taken = self.take_pages(chunk);
        if taken.is_err() {
            self.incoming = None;
        }
        taken
    }

    fn take_pages(&mut self, chunk: &[u8]) -> Result<Taken, DecodeError> {
        let mut reader = Reader::new(chunk);
        let vgp = Vgp::new(reader.read::<u16>()?);
        let pages = reader.read::<u32>()?;
        let first = reader.read::<u32>()?;
        let count = reader.read::<u32>()?;
        let end = first.checked_add(count).ok_or(DecodeError::Invalid)?;
        if count == 0 || end > pages {
            return Err(DecodeError::Invalid);
        }
        let incoming = match self.incoming.take() {
            None if first == 0 => {
                let mut memory = SharedMemory::default();
                if pages.checked_rem(PAGES_PER_GROWTH) != Some(0) {
                    return Err(DecodeError::Invalid);
                }
                let grown = memory
                    .grow(u64::from(pages.div_euclid(PAGES_PER_GROWTH)))
                    .map_err(|_| DecodeError::Invalid)?;
                debug_assert_eq!(grown, 0, "a new memory starts empty");
                Incoming {
                    vgp,
                    pages,
                    filled: 0,
                    memory,
                }
            }
            Some(incoming)
                if incoming.vgp == vgp && incoming.pages == pages && incoming.filled == first =>
            {
                incoming
            }
            None | Some(_) => return Err(DecodeError::Invalid),
        };
        let mut incoming = incoming;
        let bytes = reader.take(
            usize::try_from(count)
                .ok()
                .and_then(|count| count.checked_mul(PAGE))
                .ok_or(DecodeError::Invalid)?,
        )?;
        reader.finish()?;
        let offset = u64::from(first)
            .checked_mul(PAGE_BYTES)
            .ok_or(DecodeError::Invalid)?;
        incoming.memory.write(offset, bytes);
        incoming.filled = end;
        let mark = Mark::new(vgp, end.checked_sub(1).ok_or(DecodeError::Invalid)?);
        if end < pages {
            self.incoming = Some(incoming);
            return Ok((mark, None));
        }
        let graph = Graph::open_checked(incoming.memory).map_err(|_| DecodeError::Invalid)?;
        Ok((mark, Some((vgp, graph))))
    }
}
