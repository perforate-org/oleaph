//! Marks of what each page of a memory holds, to tell later which pages
//! changed since, without a copy of any.

#[cfg(feature = "replica")]
use std::cmp::Reverse;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many pages one block of marks is of.
const EACH: usize = 1 << 8;

/// The mark of a page never written to but with zeros.
const ZEROS: u64 = 0;

/// The marks of pages one after another, which copies share.
type Block = [u64; EACH];

/// The mark that a memory gives the pages it writes to.
///
/// No other memory gives it, nor this one once it was copied or its marks
/// were taken: so two pages of one mark at one place hold the same bytes.
#[derive(Debug)]
pub(super) struct Era(AtomicU64);

impl Era {
    /// A mark that no memory gave before.
    fn fresh() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// The mark of what is written now.
    fn mark(&mut self) -> u64 {
        *self.0.get_mut()
    }

    /// Has what is written from now on have another mark.
    fn end(&self) {
        self.0.store(Self::fresh(), Ordering::Relaxed);
    }
}

impl Default for Era {
    fn default() -> Self {
        Self(AtomicU64::new(Self::fresh()))
    }
}

impl Clone for Era {
    /// That of a copy of the memory: neither gives the mark any more that it
    /// gave before.
    fn clone(&self) -> Self {
        self.end();
        Self::default()
    }
}

/// The marks of the pages of a memory, as they were when it was asked: 8
/// bytes a page, which a copy shares.
#[derive(Debug, Clone, Default)]
pub(crate) struct Marks {
    blocks: Vec<Arc<Block>>,
    count: usize,
}

impl Marks {
    /// The marks as they are, once `era` ended.
    pub(super) fn taken(&self, era: &Era) -> Self {
        era.end();
        self.clone()
    }

    /// Has it mark `pages` pages: those past that many go, and new ones hold
    /// zeros.
    pub(super) fn resize(&mut self, pages: usize) {
        let kept = pages.div_ceil(EACH).saturating_mul(EACH);
        for gone in pages..self.count.min(kept) {
            if let Some(mark) = Self::of_mut(&mut self.blocks, gone).filter(|mark| **mark != ZEROS)
            {
                *mark = ZEROS;
            }
        }
        self.blocks
            .resize_with(pages.div_ceil(EACH), || Arc::new([ZEROS; EACH]));
        self.count = pages;
    }

    /// The mark of page `page`, if there is one.
    fn of(&self, page: usize) -> Option<u64> {
        if page >= self.count {
            return None;
        }
        let block = self.blocks.get(page.div_euclid(EACH))?;
        block.get(page.rem_euclid(EACH)).copied()
    }

    fn of_mut(blocks: &mut [Arc<Block>], page: usize) -> Option<&mut u64> {
        let block = blocks.get_mut(page.div_euclid(EACH))?;
        Arc::make_mut(block).get_mut(page.rem_euclid(EACH))
    }

    /// Whether page `page` was ever written to with more than zeros.
    #[inline]
    pub(super) fn is_written(&self, page: usize) -> bool {
        self.of(page).is_some_and(|mark| mark != ZEROS)
    }

    /// Marks page `page`, one there is, as written to in `era`.
    #[inline]
    pub(super) fn write(&mut self, page: usize, era: &mut Era) {
        let now = era.mark();
        if self.of(page) != Some(now)
            && let Some(mark) = Self::of_mut(&mut self.blocks, page)
        {
            *mark = now;
        }
    }

    /// Whether page `page` holds the same in both: one that neither has is
    /// the same.
    pub(super) fn shares(&self, other: &Self, page: usize) -> bool {
        self.of(page) == other.of(page)
    }

    /// The pages of block `at`.
    fn pages(&self, at: usize) -> Range<usize> {
        let first = at.saturating_mul(EACH);
        first..first.saturating_add(EACH).min(self.count)
    }

    /// Those of its pages that do not hold what they do in `other`,
    /// ascending: found without a look at each of the others.
    pub(super) fn unshared<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = usize> + 'a {
        let blocks = self.blocks.iter().enumerate().filter(|(at, block)| {
            let same = other.blocks.get(*at);
            same.is_none_or(|same| !Arc::ptr_eq(block, same)) || self.count != other.count
        });
        let pages = blocks.flat_map(|(at, _)| self.pages(at));
        pages.filter(|page| !self.shares(other, *page))
    }

    /// Of `others`, no longer than this, the one that shares the most pages
    /// written with it, if any does.
    #[cfg(feature = "replica")]
    pub(super) fn nearest<'m, K: Ord>(
        &self,
        others: impl Iterator<Item = (K, &'m Self)>,
    ) -> Option<K> {
        let others = others.filter(|(_, other)| other.count <= self.count);
        let shared = others.map(|(of, other)| (Reverse(self.shared(other)), of));
        let shared = shared.filter(|(Reverse(count), _)| *count > 0);
        shared.min().map(|(_, of)| of)
    }

    /// How many pages written hold the same in `other`.
    #[cfg(feature = "replica")]
    fn shared(&self, other: &Self) -> usize {
        let pages = 0..self.count;
        pages
            .filter(|page| self.is_written(*page) && self.shares(other, *page))
            .count()
    }
}
