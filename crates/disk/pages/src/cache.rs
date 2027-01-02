//! The pages last read from the files, kept in memory up to a bound.
//!
//! A page in the files changes only when a checkpoint that wrote it is
//! installed, so the cache forgets exactly those. It evicts by the clock
//! algorithm: each page has a bit set when it is read, and the hand
//! clears bits as it sweeps until it finds a page whose bit is clear.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::PageId;
use crate::page::{Bytes, PAGE};

/// How many pages the cache holds by default: 16 MiB of them.
pub(crate) const DEFAULT_PAGES: usize = 4096;

/// Whether a page was read since the hand last passed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// It was: the hand clears it and passes.
    Read,
    /// It was not: the hand evicts it.
    Passed,
}

/// One page in the cache.
#[derive(Debug)]
struct Slot {
    id: PageId,
    page: Arc<Bytes>,
    mark: Mark,
}

#[derive(Debug, Default)]
struct Clock {
    slots: Vec<Slot>,
    /// Where each page is in `slots`.
    at: HashMap<PageId, usize>,
    hand: usize,
    /// How many pages it holds at most.
    bound: usize,
}

/// Pages read from the files, at most a bound of them.
#[derive(Debug)]
pub(crate) struct Cache {
    /// Boxed: a space stays small to move, cached or not.
    clock: Box<Mutex<Clock>>,
}

impl Cache {
    /// A cache of at most `bound` pages; none when it is 0.
    pub(crate) fn new(bound: usize) -> Self {
        Self {
            clock: Box::new(Mutex::new(Clock {
                bound,
                ..Clock::default()
            })),
        }
    }

    /// One that holds nothing yet, of the same bound.
    pub(crate) fn empty(&self) -> Self {
        Self::new(self.clock.lock().bound)
    }

    /// Holds no more pages than `bytes` take from now on.
    pub(crate) fn bound(&mut self, bytes: u64) {
        let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
        self.clock.get_mut().shrink(bytes.div_euclid(PAGE));
    }

    /// How many bytes the pages it holds take.
    pub(crate) fn bytes(&self) -> u64 {
        self.clock.lock().bytes()
    }

    /// Page `id`, if the cache holds it.
    pub(crate) fn get(&self, id: PageId) -> Option<Arc<Bytes>> {
        self.clock.lock().read(id)
    }

    /// Whether it holds page `id`, which is not read for that.
    pub(crate) fn holds(&self, id: PageId) -> bool {
        self.clock.lock().holds(id)
    }

    /// Keeps `page` as page `id`, evicting another when the cache is full.
    pub(crate) fn put(&self, id: PageId, page: &Arc<Bytes>) {
        self.clock.lock().keep(id, page);
    }

    /// Forgets the pages that `gone` says a checkpoint wrote, which was
    /// installed: it looks at those it holds alone.
    pub(crate) fn forget(&self, gone: impl Fn(PageId) -> bool) {
        self.clock.lock().forget_all(gone);
    }
}

impl Clock {
    /// Holds the pages that `gone` tells no more.
    fn forget_all(&mut self, gone: impl Fn(PageId) -> bool) {
        let held = self.slots.iter().map(|slot| slot.id);
        let gone: Vec<PageId> = held.filter(|id| gone(*id)).collect();
        for id in gone {
            self.forget(id);
        }
    }

    /// How many bytes its pages take.
    fn bytes(&self) -> u64 {
        u64::try_from(self.slots.len().saturating_mul(PAGE)).unwrap_or(u64::MAX)
    }

    fn holds(&self, id: PageId) -> bool {
        self.at.contains_key(&id)
    }

    /// Page `id`, marked read, if the clock holds it.
    fn read(&mut self, id: PageId) -> Option<Arc<Bytes>> {
        let index = *self.at.get(&id)?;
        let slot = self.slots.get_mut(index)?;
        slot.mark = Mark::Read;
        Some(Arc::clone(&slot.page))
    }

    /// Holds no more than `bound` pages from now on.
    fn shrink(&mut self, bound: usize) {
        self.bound = bound;
        for _ in bound..self.slots.len() {
            let index = self.victim();
            if let Some(evicted) = self.slots.get(index).map(|slot| slot.id) {
                self.forget(evicted);
            }
        }
    }

    /// Keeps `page` as page `id`, evicting another once as many are held as
    /// may be.
    fn keep(&mut self, id: PageId, page: &Arc<Bytes>) {
        if self.bound == 0 || self.at.contains_key(&id) {
            return;
        }
        let slot = Slot {
            id,
            page: Arc::clone(page),
            mark: Mark::Passed,
        };
        if self.slots.len() < self.bound {
            let _none = self.at.insert(id, self.slots.len());
            self.slots.push(slot);
            return;
        }
        let index = self.victim();
        if let Some(old) = self.slots.get_mut(index) {
            let evicted = std::mem::replace(old, slot).id;
            let _gone = self.at.remove(&evicted);
            let _none = self.at.insert(id, index);
        }
    }

    /// Forgets page `id`, if the clock holds it.
    fn forget(&mut self, id: PageId) {
        let Some(index) = self.at.remove(&id) else {
            return;
        };
        let _removed = self.slots.swap_remove(index);
        // The last page took its slot, unless it was the last.
        if let Some(moved) = self.slots.get(index).map(|slot| slot.id) {
            let _old = self.at.insert(moved, index);
        }
    }

    /// The slot to evict: the first from the hand on whose page was not
    /// read since the hand last passed, clearing the bits it passes.
    fn victim(&mut self) -> usize {
        let len = self.slots.len();
        // Forgetting pages may have left the hand past the end.
        self.hand = self.hand.checked_rem(len).unwrap_or(0);
        // Two sweeps at most: the first clears every bit it passes.
        for _ in 0..len.saturating_mul(2) {
            let index = self.hand;
            self.hand = index.saturating_add(1).checked_rem(len).unwrap_or(0);
            match self.slots.get_mut(index) {
                Some(slot) if slot.mark == Mark::Read => slot.mark = Mark::Passed,
                _ => return index,
            }
        }
        self.hand
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Cache;
    use crate::PageId;
    use crate::page::PAGE;

    fn page(byte: u8) -> Arc<[u8; PAGE]> {
        Arc::new([byte; PAGE])
    }

    #[test]
    fn a_cache_keeps_what_it_was_given_up_to_its_bound() {
        let cache = Cache::new(2);
        cache.put(PageId::new(1), &page(1));
        cache.put(PageId::new(2), &page(2));
        assert_eq!(cache.get(PageId::new(1)), Some(page(1)), "kept");
        cache.put(PageId::new(3), &page(3));
        assert_eq!(cache.get(PageId::new(1)), Some(page(1)), "read lately");
        assert_eq!(cache.get(PageId::new(2)), None, "evicted");
        assert_eq!(cache.get(PageId::new(3)), Some(page(3)), "the newest");
        cache.put(PageId::new(3), &page(3));
        assert!(cache.get(PageId::new(1)).is_some(), "3 was there already");
    }

    #[test]
    fn the_hand_evicts_in_turn_what_was_not_read() {
        let cache = Cache::new(3);
        for id in 1..=4 {
            cache.put(PageId::new(id), &page(u8::try_from(id).unwrap()));
        }
        assert_eq!(cache.get(PageId::new(1)), None, "the first evicted");
        assert_eq!(cache.get(PageId::new(2)), Some(page(2)), "then kept");
        cache.forget(|id| [4, 3].contains(&id.get()));
        for id in 5..=7 {
            cache.put(PageId::new(id), &page(u8::try_from(id).unwrap()));
        }
        assert_eq!(cache.get(PageId::new(2)), Some(page(2)), "read lately");
        assert_eq!(cache.get(PageId::new(5)), None, "past the hand");
        assert_eq!(cache.get(PageId::new(7)), Some(page(7)), "the newest");
    }

    #[test]
    fn a_page_forgotten_is_read_again() {
        let cache = Cache::new(4);
        for id in 1..=3 {
            cache.put(PageId::new(id), &page(u8::try_from(id).unwrap()));
        }
        cache.forget(|id| [1, 9].contains(&id.get()));
        assert_eq!(cache.get(PageId::new(1)), None, "forgotten");
        assert_eq!(cache.get(PageId::new(2)), Some(page(2)), "kept");
        assert_eq!(cache.get(PageId::new(3)), Some(page(3)), "moved");
        cache.put(PageId::new(1), &page(9));
        assert_eq!(cache.get(PageId::new(1)), Some(page(9)), "the new one");
    }

    #[test]
    fn a_cache_lets_go_of_what_its_bound_leaves_no_room_for() {
        let mut cache = Cache::new(4);
        for id in 1..=4 {
            cache.put(PageId::new(id), &page(u8::try_from(id).unwrap()));
        }
        assert!(cache.get(PageId::new(1)).is_some());
        assert_eq!(cache.bytes(), 4 * 4096);
        cache.bound(2 * 4096 + 1);
        assert_eq!(cache.bytes(), 2 * 4096, "as many whole pages as fit");
        assert!(cache.get(PageId::new(1)).is_some(), "read lately");
        cache.put(PageId::new(5), &page(5));
        assert_eq!(cache.bytes(), 2 * 4096, "no more from then on");
        let next = cache.empty();
        assert_eq!(next.bytes(), 0);
        for id in 1..=4 {
            next.put(PageId::new(id), &page(1));
        }
        assert_eq!(next.bytes(), 2 * 4096, "of the same bound");
        cache.bound(8 * 4096);
        for id in 1..=9 {
            cache.put(PageId::new(id), &page(1));
        }
        assert_eq!(cache.bytes(), 8 * 4096, "room for more again");
    }

    #[test]
    fn an_empty_cache_holds_nothing() {
        let cache = Cache::new(0);
        cache.put(PageId::new(1), &page(1));
        assert_eq!(cache.get(PageId::new(1)), None);
    }
}
