//! A graph's bytes in memory, in pages that copies share until one of
//! them writes.

use std::sync::Arc;

use lara_graph::memory::{GrowFailed, Memory, PAGE_SIZE};

/// The bytes of a page.
pub const PAGE: usize = 4096;

/// A page as a length.
const PAGE_LEN: u64 = 4096;

/// How many pages one of the graph's growth units holds.
const PAGES_PER_GROWTH: u64 = PAGE_SIZE.div_euclid(PAGE_LEN);

type Page = [u8; PAGE];

/// A graph's memory: 4 KiB pages, each held by reference count.
///
/// A copy ([`Clone`]) costs a reference count a page and shares every
/// page; a write copies the one page it lands on first, if another copy
/// still holds it. So a replica can set its graph aside as it is now in
/// an instant, for a snapshot or a reader, and go on writing. Pages grown
/// and never written share one page of zeros.
///
/// The pages are the graph's own page size: lara-graph lays its records
/// out in 4 KiB pages, so a change touches few of them.
#[derive(Debug, Clone)]
pub struct SharedMemory {
    pages: Vec<Arc<Page>>,
    zeros: Arc<Page>,
}

impl Default for SharedMemory {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            zeros: Arc::new([0; PAGE]),
        }
    }
}

impl SharedMemory {
    /// How many pages it holds.
    #[must_use]
    pub const fn pages(&self) -> usize {
        self.pages.len()
    }

    /// The page numbered `page`, if it holds one.
    #[must_use]
    pub fn page(&self, page: usize) -> Option<&[u8; PAGE]> {
        self.pages.get(page).map(|page| &**page)
    }

    /// Whether page `page` is the same page in both memories, never
    /// written by either since they were one: a page neither holds is
    /// the same in both.
    #[must_use]
    pub fn shares(&self, other: &Self, page: usize) -> bool {
        match (self.pages.get(page), other.pages.get(page)) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }

    /// The pages `offset..offset + len` spans, as page number, the offset
    /// within it and the length within it, in order.
    fn spans(offset: u64, len: usize) -> impl Iterator<Item = (usize, usize, usize)> {
        let mut at = offset;
        let mut left = u64::try_from(len).unwrap_or(u64::MAX);
        std::iter::from_fn(move || {
            if left == 0 {
                return None;
            }
            let page = usize::try_from(at.checked_div(PAGE_LEN)?).ok()?;
            let within = at.checked_rem(PAGE_LEN)?;
            let here = left.min(PAGE_LEN.checked_sub(within)?);
            at = at.checked_add(here)?;
            left = left.checked_sub(here)?;
            Some((
                page,
                usize::try_from(within).ok()?,
                usize::try_from(here).ok()?,
            ))
        })
    }
}

impl Memory for SharedMemory {
    fn size(&self) -> u64 {
        u64::try_from(self.pages.len())
            .unwrap_or(u64::MAX)
            .checked_div(PAGES_PER_GROWTH)
            .unwrap_or(0)
    }

    fn grow(&mut self, pages: u64) -> Result<u64, GrowFailed> {
        let previous = self.size();
        let failed = GrowFailed::new(previous, pages);
        let added = pages
            .checked_mul(PAGES_PER_GROWTH)
            .and_then(|added| usize::try_from(added).ok())
            .ok_or(failed)?;
        self.pages.try_reserve(added).map_err(|_| failed)?;
        self.pages
            .extend(std::iter::repeat_with(|| Arc::clone(&self.zeros)).take(added));
        Ok(previous)
    }

    fn read(&self, offset: u64, buf: &mut [u8]) {
        let mut done = 0_usize;
        for (page, within, len) in Self::spans(offset, buf.len()) {
            let from = self
                .pages
                .get(page)
                .and_then(|page| page.get(within..within.saturating_add(len)));
            let to = buf.get_mut(done..done.saturating_add(len));
            if let (Some(from), Some(to)) = (from, to) {
                to.copy_from_slice(from);
            }
            done = done.saturating_add(len);
        }
    }

    fn write(&mut self, offset: u64, buf: &[u8]) {
        let mut done = 0_usize;
        for (page, within, len) in Self::spans(offset, buf.len()) {
            let from = buf.get(done..done.saturating_add(len));
            let to = self
                .pages
                .get_mut(page)
                .and_then(|page| Arc::make_mut(page).get_mut(within..within.saturating_add(len)));
            if let (Some(from), Some(to)) = (from, to) {
                to.copy_from_slice(from);
            }
            done = done.saturating_add(len);
        }
    }

    fn slice(&self, offset: u64, len: usize) -> Option<&[u8]> {
        let mut spans = Self::spans(offset, len);
        let (page, within, here) = spans.next()?;
        if spans.next().is_some() {
            return None;
        }
        self.pages.get(page)?.get(within..within.checked_add(here)?)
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
                while memory.size() * PAGE_SIZE < end {
                    let _: u64 = memory.grow(1).unwrap();
                }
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
                if let Some(lent) = memory.slice(offset, bytes.len()) {
                    prop_assert_eq!(lent, &bytes[..]);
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
    }

    #[test]
    fn a_graph_lives_on_it() {
        use lara_graph::{EdgeLabel, Graph};
        let mut graph = Graph::init(SharedMemory::default()).unwrap();
        let a = graph.add_node().unwrap();
        let b = graph.add_node().unwrap();
        graph.add_edge(a, b, EdgeLabel::new(0)).unwrap();
        let memory = graph.into_memory();
        let reopened = Graph::open_checked(memory).unwrap();
        assert_eq!(reopened.edge_count(), 1);
    }
}
