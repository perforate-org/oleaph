//! A graph's bytes in memory, in pages that copies share until one of
//! them writes.

#[cfg(feature = "replica")]
use std::io;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use lara_graph::memory::{GrowFailed, Memory, PAGE_SIZE, Prefetch, prefetch_in};

mod aside;
mod marks;
#[cfg(not(feature = "replica"))]
mod nowhere;
mod page;
#[cfg(feature = "replica")]
mod slot;
#[cfg(feature = "replica")]
mod swap;

pub(in crate::partitions) use aside::Aside;
use marks::Era;
pub(crate) use marks::Marks;
#[cfg(not(feature = "replica"))]
use nowhere::Slot;
use page::{Away, Page};
#[cfg(feature = "replica")]
pub(crate) use slot::Slot;
#[cfg(feature = "replica")]
pub use swap::Swap;

/// The bytes of a page.
pub const PAGE: usize = 4096;

/// A page as a length.
const PAGE_LEN: u64 = 4096;

/// How many pages one of the graph's growth units holds.
pub(crate) const PAGES_PER_GROWTH: u64 = PAGE_SIZE.div_euclid(PAGE_LEN);

/// How many pages a block has.
const EACH: usize = 1 << 8;

/// Where pages are that a file has.
#[cfg(feature = "replica")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resting {
    /// In the file, and in memory too if they were.
    InBoth,
    /// In the file alone, until they are looked at.
    InFile,
}

/// Pages one after another, which copies share.
type Block = [Page; EACH];

/// A graph's memory: 4 KiB pages, each held by a count of the copies.
///
/// A copy ([`Clone`]) costs a reference count for each 256 pages and shares every
/// page; a write copies the one page it lands on first, if another copy
/// still holds it. So a replica can set its graph aside as it is now in
/// an instant, for a snapshot or a reader, and go on writing. Pages grown
/// and never written to but with zeros share one page of zeros, which
/// takes nothing.
///
/// The pages are the graph's own page size: lara-graph lays its records
/// out in 4 KiB pages, so a change touches few of them.
#[derive(Debug, Clone)]
pub struct SharedMemory {
    /// The pages, and pages of zeros past the last.
    blocks: Aside<Arc<Block>>,
    /// How many pages there are.
    count: usize,
    /// How many of them were written.
    written: usize,
    /// Which bytes each page holds, told apart from all it held before.
    marks: Marks,
    /// The mark of what is written next.
    era: Era,
    /// How many pages were let go of from memory, less those read back.
    away: Away,
    /// The page that is looked at next for one to let go of.
    #[cfg(feature = "replica")]
    hand: usize,
    zeros: Page,
}

impl Default for SharedMemory {
    fn default() -> Self {
        Self {
            blocks: Aside::default(),
            count: 0,
            written: 0,
            marks: Marks::default(),
            era: Era::default(),
            away: Away::default(),
            #[cfg(feature = "replica")]
            hand: 0,
            zeros: Page::zeros(),
        }
    }
}

/// Two memories are equal when they hold the same bytes, shared or not.
impl PartialEq for SharedMemory {
    fn eq(&self, other: &Self) -> bool {
        self.count == other.count
            && self
                .marks
                .unshared(&other.marks)
                .all(|page| self.page(page) == other.page(page))
    }
}

impl Eq for SharedMemory {}

impl SharedMemory {
    /// How many pages it holds.
    #[must_use]
    pub const fn pages(&self) -> usize {
        self.count
    }

    /// The bytes of the pages written, which are those it takes, in memory or
    /// not.
    #[must_use]
    pub fn written(&self) -> u64 {
        Self::bytes(self.written)
    }

    /// The bytes of the pages written that are in memory.
    #[must_use]
    pub fn resident(&self) -> u64 {
        Self::bytes(self.written.saturating_sub(self.away.count()))
    }

    fn bytes(pages: usize) -> u64 {
        u64::try_from(pages)
            .unwrap_or(u64::MAX)
            .saturating_mul(PAGE_LEN)
    }

    /// Has it hold `pages` pages: those past that many go, and new ones hold
    /// zeros.
    pub(crate) fn resize(&mut self, pages: usize) {
        for gone in pages..self.count {
            if self.marks.is_written(gone)
                && let Some(page) = Self::at_mut(&mut self.blocks, gone)
            {
                // Read back first, if it is not in memory: so it counts as
                // one that came back.
                let _here = page.bytes(&self.away);
                *page = self.zeros.clone();
                self.written = self.written.saturating_sub(1);
            }
        }
        let zeros = || Arc::new(std::array::from_fn(|_| self.zeros.clone()));
        self.blocks.resize_with(pages.div_ceil(EACH), zeros);
        self.marks.resize(pages);
        self.count = pages;
    }

    /// The page numbered `page`, if it holds one.
    #[inline]
    fn at(&self, page: usize) -> Option<&Page> {
        if page >= self.count {
            return None;
        }
        let block = self.blocks.get(page.div_euclid(EACH))?;
        block.get(page.rem_euclid(EACH))
    }

    /// The page numbered `page` of `blocks`, to change, in a block that no
    /// copy shares.
    fn at_mut(blocks: &mut [Arc<Block>], page: usize) -> Option<&mut Page> {
        let block = blocks.get_mut(page.div_euclid(EACH))?;
        Arc::make_mut(block).get_mut(page.rem_euclid(EACH))
    }

    /// The page numbered `page`, if it holds one.
    #[must_use]
    pub fn page(&self, page: usize) -> Option<&[u8; PAGE]> {
        self.at(page)?.bytes(&self.away).as_ref().try_into().ok()
    }

    /// The bytes of the page numbered `page`, if it holds one, for who reads
    /// each page once: one that is not in memory does not come back for it,
    /// and none counts as looked at.
    pub(crate) fn glance(&self, page: usize) -> Option<Bytes> {
        Some(self.at(page)?.glance())
    }

    /// What tells later which pages changed since now: it keeps none of them.
    pub(crate) fn marks(&self) -> Marks {
        self.marks.taken(&self.era)
    }

    /// Whether page `page` is the same page in both memories, never
    /// written by either since they were one: a page neither holds is
    /// the same in both.
    #[must_use]
    pub fn shares(&self, other: &Self, page: usize) -> bool {
        self.marks.shares(&other.marks, page)
    }

    /// Of `others`, the marks of memories no longer than this, those that
    /// share the most pages with it, if any do.
    #[cfg(feature = "replica")]
    pub(crate) fn nearest<'m, K: Ord>(
        &self,
        others: impl Iterator<Item = (K, &'m Marks)>,
    ) -> Option<K> {
        self.marks.nearest(others)
    }

    /// Those of its pages written since `then`, ascending: found without a
    /// look at each of the others.
    pub(crate) fn since<'a>(&'a self, then: &'a Marks) -> impl Iterator<Item = usize> + 'a {
        self.marks.unshared(then)
    }

    /// Lets go from memory of up to `most` pages, which `swap` has or gets, of
    /// those not looked at since it last came by them: how many.
    ///
    /// # Errors
    ///
    /// When they cannot be written: all of them stay then.
    #[cfg(feature = "replica")]
    pub(crate) fn shed(&mut self, swap: &Arc<Swap>, most: usize) -> io::Result<usize> {
        let cold = self.cold(most);
        // The file has those already that came back and were not written to.
        let new = cold
            .iter()
            .filter_map(|index| self.at(*index)?.unfiled().cloned());
        let mut new = swap.write(&new.collect::<Vec<_>>())?.into_iter();
        for index in &cold {
            let Some(page) = Self::at_mut(&mut self.blocks, *index) else {
                continue;
            };
            if page.leave(|| new.next().map(Slot::Swapped)) {
                self.away.went();
            }
        }
        Ok(cold.len())
    }

    /// Has those of `pages` that hold what they did at `then` be where `slot` tells,
    /// by their numbers, that a file has them: a page changed since stays as
    /// it is.
    #[cfg(feature = "replica")]
    pub(crate) fn rest(
        &mut self,
        then: &Marks,
        pages: Range<usize>,
        slot: impl Fn(usize) -> Option<Slot>,
        resting: Resting,
    ) {
        for index in pages.start..pages.end.min(self.count) {
            if !self.marks.is_written(index) || !self.marks.shares(then, index) {
                continue;
            }
            let Some(slot) = slot(index) else { continue };
            let Some(page) = Self::at_mut(&mut self.blocks, index) else {
                continue;
            };
            if page.rest(slot, resting) {
                self.away.went();
            }
        }
    }

    /// Up to `most` pages that were written, are in memory, and were not
    /// looked at since it last came by them.
    ///
    /// It goes round the pages as a clock does (Corbató, 1968), from where it
    /// last was, and round once at most.
    #[cfg(feature = "replica")]
    fn cold(&mut self, most: usize) -> Vec<usize> {
        let mut cold = Vec::new();
        for _ in 0..self.count {
            if cold.len() >= most {
                break;
            }
            let index = if self.hand < self.count { self.hand } else { 0 };
            self.hand = index.saturating_add(1);
            let page = self.at(index).filter(|page| page.held().is_some());
            let page = page.filter(|_| self.marks.is_written(index));
            if page.is_some_and(|page| !page.was_warm()) {
                cold.push(index);
            }
        }
        cold
    }

    /// The page number and the bounds within it of `offset..offset + len`,
    /// if that lies on one page, as most of what a graph reads does.
    #[inline]
    fn within(offset: u64, len: usize) -> Option<(usize, Range<usize>)> {
        let page = usize::try_from(offset.div_euclid(PAGE_LEN)).ok()?;
        let start = usize::try_from(offset.rem_euclid(PAGE_LEN)).ok()?;
        let end = start.checked_add(len).filter(|end| *end <= PAGE)?;
        Some((page, start..end))
    }

    /// Writes `bytes` at `bounds` of page `page`, if it holds one. Zeros
    /// change nothing on the page of zeros, as when a page never written is
    /// read back from a chunk.
    fn put(&mut self, page: usize, bounds: Range<usize>, bytes: &[u8]) {
        if page >= self.count {
            return;
        }
        let is_new = !self.marks.is_written(page);
        if is_new && bytes.iter().all(|byte| *byte == 0) {
            return;
        }
        let Some(held) = Self::at_mut(&mut self.blocks, page) else {
            return;
        };
        if is_new {
            self.written = self.written.saturating_add(1);
        }
        self.marks.write(page, &mut self.era);
        held.put(bounds, bytes, &self.away);
    }

    /// The pages `offset..offset + len` spans, as page number, the offset
    /// within it and the length within it, in order.
    pub(crate) fn spans(offset: u64, len: usize) -> impl Iterator<Item = (usize, usize, usize)> {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        // The pages of the first and the last byte: a count fixed up
        // front, so that the walk ends whatever it meets on the way.
        let first = offset.div_euclid(PAGE_LEN);
        let count = offset
            .checked_add(len)
            .and_then(|end| end.checked_sub(1))
            .map_or(0, |last| {
                last.div_euclid(PAGE_LEN)
                    .saturating_sub(first)
                    .saturating_add(1)
            });
        (0..count).filter_map(move |step| {
            let page = first.checked_add(step)?;
            let start = page.checked_mul(PAGE_LEN)?.max(offset);
            let end = page
                .checked_add(1)?
                .checked_mul(PAGE_LEN)?
                .min(offset.checked_add(len)?);
            Some((
                usize::try_from(page).ok()?,
                usize::try_from(start.checked_rem(PAGE_LEN)?).ok()?,
                usize::try_from(end.checked_sub(start)?).ok()?,
            ))
        })
    }
}

// The bytes, as lara-graph's proofs see a memory: under Verus its
// `Memory` asks for them. Nothing here is verified; the contract the
// methods below keep is tested against a byte model.
#[cfg(verus_keep_ghost)]
vstd::prelude::verus! {

/// The memory, to Verus: a type it does not look inside.
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExSharedMemory(SharedMemory);

impl vstd::prelude::View for SharedMemory {
    type V = vstd::prelude::Seq<u8>;

    uninterp spec fn view(&self) -> vstd::prelude::Seq<u8>;
}

} // verus!

impl Memory for SharedMemory {
    fn size(&self) -> u64 {
        u64::try_from(self.count)
            .unwrap_or(u64::MAX)
            .checked_div(PAGES_PER_GROWTH)
            .unwrap_or(0)
    }

    fn grow(&mut self, pages: u64) -> Result<u64, GrowFailed> {
        let previous = self.size();
        let failed = GrowFailed::new(previous, pages);
        let grown = pages
            .checked_mul(PAGES_PER_GROWTH)
            .and_then(|added| self.count.checked_add(usize::try_from(added).ok()?))
            .ok_or(failed)?;
        // Out of memory, this ends the process, as any allocation does: a
        // replica that refused a change the others applied would hold
        // another graph than they do.
        self.resize(grown);
        Ok(previous)
    }

    fn read(&self, offset: u64, buf: &mut [u8]) {
        if let Some(from) = self.slice(offset, buf.len()) {
            buf.copy_from_slice(from);
            return;
        }
        let mut done = 0_usize;
        for (page, within, len) in Self::spans(offset, buf.len()) {
            let from = self
                .at(page)
                .map(|page| page.bytes(&self.away))
                .and_then(|page| page.get(within..within.saturating_add(len)));
            let to = buf.get_mut(done..done.saturating_add(len));
            if let (Some(from), Some(to)) = (from, to) {
                to.copy_from_slice(from);
            }
            done = done.saturating_add(len);
        }
    }

    fn write(&mut self, offset: u64, buf: &[u8]) {
        if let Some((page, bounds)) = Self::within(offset, buf.len()) {
            self.put(page, bounds, buf);
            return;
        }
        let mut rest = buf;
        for (page, start, len) in Self::spans(offset, buf.len()) {
            let Some((here, after)) = rest.split_at_checked(len) else {
                return;
            };
            self.put(page, start..start.saturating_add(len), here);
            rest = after;
        }
    }

    #[inline]
    fn slice(&self, offset: u64, len: usize) -> Option<&[u8]> {
        let (page, bounds) = Self::within(offset, len)?;
        self.at(page)?.bytes(&self.away).get(bounds)
    }

    /// Waits for no more than where the page lies, which the pages' list
    /// tells: that is small enough to stay near.
    #[inline]
    fn prefetch(&self, offset: u64) -> Prefetch {
        // Past the end there is nothing to hint, but the memory still takes
        // hints: lara-graph asks at 0, of an empty one too.
        let page = usize::try_from(offset.div_euclid(PAGE_LEN)).ok();
        let page = page.and_then(|page| self.at(page));
        let bytes = page.unwrap_or(&self.zeros).held();
        let bytes = bytes.or_else(|| self.zeros.held());
        prefetch_in(
            bytes.map_or(&[], |bytes| &**bytes),
            offset.rem_euclid(PAGE_LEN),
        )
    }
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "test code: sizes are small"
)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn it_takes_the_pages_written_with_more_than_zeros() {
        let mut memory = SharedMemory::default();
        assert_eq!(memory.written(), 0, "none");
        assert_eq!(memory.grow(1), Ok(0));
        memory.write(0, &[0; 3 * PAGE]);
        assert_eq!(memory.written(), 0, "zeros");
        memory.write(PAGE_LEN - 1, &[1, 0]);
        assert_eq!(memory.written(), PAGE_LEN, "one page, zeros past it");
        memory.write(PAGE_LEN - 1, &[0]);
        assert_eq!(memory.written(), PAGE_LEN, "written, whatever it holds");
        let mut last = [7; 1];
        memory.read(PAGE_LEN - 1, &mut last);
        assert_eq!(last, [0], "zeros are written over what was there");
        memory.write(2 * PAGE_LEN, &[1]);
        assert_eq!(memory.written(), 2 * PAGE_LEN, "and another");
    }

    #[test]
    fn what_is_written_after_a_copy_is_not_shared_with_it() {
        let mut memory = SharedMemory::default();
        memory.resize(1);
        memory.write(0, &[1]);
        let copy = memory.clone();
        memory.write(0, &[2]);
        assert_eq!(memory.since(&copy.marks()).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn one_with_more_pages_does_not_share_those() {
        let mut one = SharedMemory::default();
        one.resize(1);
        let mut more = one.clone();
        more.resize(2);
        assert_eq!(one.since(&one.marks()).count(), 0);
        assert_eq!(more.since(&one.marks()).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn pages_go_once_nobody_looks_at_them() {
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(Swap::new(dir.path()).unwrap());
        let mut memory = SharedMemory::default();
        memory.resize(2);
        memory.write(0, &[1; 2 * PAGE]);
        assert_eq!(memory.shed(&swap, 2).unwrap(), 0, "both were just written");
        assert_eq!(memory.shed(&swap, 2).unwrap(), 2, "one round has them both");
    }

    #[test]
    fn pages_let_go_of_come_back_with_zeros() {
        let mut memory = SharedMemory::default();
        memory.resize(3);
        memory.write(PAGE_LEN, &[7]);
        memory.write(2 * PAGE_LEN, &[7]);
        memory.resize(2);
        assert_eq!(memory.written(), PAGE_LEN, "the one that is left");
        memory.resize(3);
        let mut read = [1; 2];
        memory.read(PAGE_LEN, &mut read[..1]);
        memory.read(2 * PAGE_LEN, &mut read[1..]);
        assert_eq!(read, [7, 0]);
    }

    proptest! {
        /// Reads give back what was last written, across page bounds, and a
        /// copy keeps what it held when it was made.
        #[test]
        fn reads_what_was_written(
            writes in proptest::collection::vec((0_u64..3 * PAGE_LEN * 16, proptest::collection::vec(any::<u8>(), 0..9000)), 1..12),
        ) {
            let mut memory = SharedMemory::default();
            let mut model = Vec::new();
            for (offset, bytes) in writes {
                let end = offset + bytes.len() as u64;
                let size = memory.size();
                let wanted = end.div_ceil(PAGE_SIZE).max(size);
                prop_assert_eq!(memory.grow(wanted - size), Ok(size));
                prop_assert_eq!(memory.size(), wanted);
                model.resize(usize::try_from(memory.size() * PAGE_SIZE).unwrap(), 0);
                let before = memory.clone();
                let before_model = model.clone();
                memory.write(offset, &bytes);
                let at = usize::try_from(offset).unwrap();
                model[at..at + bytes.len()].copy_from_slice(&bytes);

                let mut all = vec![0; model.len()];
                memory.read(0, &mut all);
                prop_assert_eq!(&all, &model);
                let mut old = vec![0; before_model.len()];
                before.read(0, &mut old);
                prop_assert_eq!(&old, &before_model, "the copy is untouched");
                let within_a_page = offset.div_euclid(PAGE_LEN) == (offset + bytes.len().max(1) as u64 - 1).div_euclid(PAGE_LEN);
                let lent = memory.slice(offset, bytes.len());
                prop_assert_eq!(lent.is_some(), within_a_page, "lends what lies in one page");
                if let Some(lent) = lent {
                    prop_assert_eq!(lent, &bytes[..]);
                }
            }
        }
    }

    /// What is done to a memory next.
    #[derive(Debug, Clone)]
    enum Step {
        Write(u64, Vec<u8>),
        /// Reads one page of it.
        Look(usize),
        Shed(usize),
        Copy,
        Resize(usize),
    }

    fn step() -> impl Strategy<Value = Step> {
        let bytes = proptest::collection::vec(any::<u8>(), 0..6000);
        prop_oneof![
            4 => (0_u64..40 * PAGE_LEN, bytes).prop_map(|(at, bytes)| Step::Write(at, bytes)),
            3 => (0_usize..48).prop_map(Step::Look),
            4 => (0_usize..60).prop_map(Step::Shed),
            1 => Just(Step::Copy),
            1 => (40_usize..50).prop_map(Step::Resize),
        ]
    }

    proptest! {
        /// A memory whose pages go to a file and come back holds what one
        /// does that keeps them, and so do its copies.
        #[test]
        fn pages_let_go_of_come_back(steps in proptest::collection::vec(step(), 1..60)) {
            let dir = tempfile::tempdir().unwrap();
            let swap = Arc::new(Swap::new(dir.path()).unwrap());
            let (mut memory, mut model) = (SharedMemory::default(), SharedMemory::default());
            memory.resize(48);
            model.resize(48);
            let mut copies = Vec::new();
            for step in steps {
                match step {
                    Step::Write(at, bytes) => {
                        memory.write(at, &bytes);
                        model.write(at, &bytes);
                    }
                    Step::Look(page) => prop_assert_eq!(memory.page(page), model.page(page)),
                    Step::Shed(most) => {
                        let before = memory.resident();
                        let shed = memory.shed(&swap, most).unwrap();
                        prop_assert!(shed <= most);
                        let shed = u64::try_from(shed).unwrap();
                        prop_assert_eq!(memory.resident(), before - shed * PAGE_LEN);
                    }
                    Step::Copy => copies.push((memory.clone(), model.clone())),
                    Step::Resize(pages) => {
                        memory.resize(pages);
                        model.resize(pages);
                    }
                }
                let held = memory.blocks.iter().flat_map(|block| block.iter());
                let held = held.take(memory.count).enumerate();
                let held = held.filter(|(at, page)| memory.marks.is_written(*at) && page.held().is_some());
                prop_assert_eq!(memory.resident(), held.count() as u64 * PAGE_LEN);
                prop_assert_eq!(memory.written(), model.written());
            }
            copies.push((memory, model));
            for (one, kept) in copies {
                prop_assert_eq!(one.pages(), kept.pages());
                for page in 0..one.pages() {
                    prop_assert_eq!(one.page(page), kept.page(page));
                }
            }
        }
    }

    #[test]
    fn a_copy_shares_the_pages_neither_wrote() {
        let mut memory = SharedMemory::default();
        assert_eq!(memory.grow(1), Ok(0));
        assert_eq!(memory.pages(), 16);
        let copy = memory.clone();
        memory.write(PAGE_LEN * 3 + 10, &[1, 2, 3]);
        let shared: Vec<bool> = (0..16).map(|page| memory.shares(&copy, page)).collect();
        assert_eq!(
            shared.iter().filter(|&&same| !same).count(),
            1,
            "only page 3 split: {shared:?}"
        );
        assert!(!memory.shares(&copy, 3), "page 3 was written");
        assert_eq!(
            memory.page(3).map(|page| page[10..13].to_vec()),
            Some(vec![1, 2, 3])
        );
        assert_eq!(copy.page(3), Some(&[0; PAGE]));
        assert_eq!(memory.page(16), None);
        assert!(memory.shares(&copy, 16), "neither holds page 16");
        assert!(
            !memory.shares(&SharedMemory::default(), 0),
            "one holds page 0"
        );
    }

    #[test]
    fn it_takes_hints_wherever_the_processor_does() {
        let hints = prefetch_in(&[], 0);
        let mut memory = SharedMemory::default();
        assert_eq!(memory.prefetch(0), hints, "an empty one");
        assert_eq!(memory.grow(1), Ok(0));
        for offset in [0, PAGE_LEN + 5, PAGE_SIZE, u64::MAX] {
            assert_eq!(memory.prefetch(offset), hints, "at {offset}");
        }
        if cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            assert_eq!(hints, Prefetch::Hinted);
        }
    }

    #[test]
    fn a_graph_lives_on_it() {
        use lara_graph::{EdgeLabel, Graph};
        let mut graph = Graph::init(SharedMemory::default()).unwrap();
        let a = graph.add_node().unwrap();
        let b = graph.add_node().unwrap();
        graph.add_edge(a, b, EdgeLabel::new(0)).unwrap();
        let copy = graph.clone();
        graph.add_edge(b, a, EdgeLabel::new(0)).unwrap();
        assert_eq!(
            (graph.edge_count(), copy.edge_count()),
            (2, 1),
            "the copy is apart"
        );
        let memory = graph.into_memory();
        let reopened = Graph::open_checked(memory).unwrap();
        assert_eq!(reopened.edge_count(), 2);
    }
}
