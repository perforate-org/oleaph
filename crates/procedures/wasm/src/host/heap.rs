//! What bounds the memory a call holds.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use oleaph_storage::Heap;
use wasmtime::ResourceLimiter;

use crate::host::standing::Standing;

/// Bounds the linear memories of a call together: a component's own, those of
/// an engine it carries, and those of the stores that work out results for it.
///
/// What it answers depends on what the call asked for alone, so every
/// replica gives a call the same.
#[derive(Debug)]
pub(crate) struct Held {
    /// The bytes that the memories of all stores of the call hold.
    all: Arc<AtomicUsize>,
    /// Those of them that are this store's.
    own: usize,
    most: usize,
    /// Whether what the store comes to is right for its call alone: it is once it
    /// asked for more than there was.
    standing: Standing,
}

impl Held {
    /// None yet, and as much as `heap` lets a call hold at most.
    pub(crate) fn within(heap: Heap, standing: Standing) -> Self {
        Self {
            all: Arc::default(),
            own: 0,
            most: heap.bytes(),
            standing,
        }
    }

    /// What another store of the same call holds: as much as the others leave.
    pub(crate) fn beside(&self, standing: Standing) -> Self {
        Self {
            all: Arc::clone(&self.all),
            own: 0,
            most: self.most,
            standing,
        }
    }
}

/// The memories go with their store.
impl Drop for Held {
    fn drop(&mut self) {
        let _before = self.all.fetch_sub(self.own, Ordering::Relaxed);
    }
}

impl ResourceLimiter for Held {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // A memory that says itself how large it may be grows no further,
        // whatever is answered here: nothing is to count for it.
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }
        let more = desired.saturating_sub(current);
        // One store of a call runs at a time.
        let held = self.all.load(Ordering::Relaxed).saturating_add(more);
        let fits = held <= self.most;
        if fits {
            self.all.store(held, Ordering::Relaxed);
            self.own = self.own.saturating_add(more);
        } else {
            self.standing.is_fleeting();
        }
        Ok(fits)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(maximum.is_none_or(|maximum| desired <= maximum))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Heap;
    use wasmtime::ResourceLimiter as _;

    use super::Held;
    use crate::host::standing::{Standing, Stands};

    const MIB: usize = 1 << 20;

    #[test]
    fn the_memories_of_a_call_count_together() {
        let mut held = Held::within(Heap::new(4).unwrap(), Standing::default());
        let mut grows = |from: usize, to: usize, most: Option<usize>| {
            held.memory_growing(from * MIB, to * MIB, most.map(|most| most * MIB))
                .unwrap()
        };
        assert!(grows(0, 2, None), "the first");
        assert!(!grows(0, 3, None), "a second that is too large");
        assert!(!grows(0, 2, Some(1)), "past what it says itself");
        assert!(grows(0, 1, Some(1)), "a second");
        assert!(grows(2, 3, None), "the first grows into what is left");
        assert!(!grows(3, 4, None), "which is all");
    }

    #[test]
    fn the_stores_of_a_call_share_what_it_may_hold() {
        let mut call = Held::within(Heap::new(4).unwrap(), Standing::default());
        assert!(call.memory_growing(0, 3 * MIB, None).unwrap());
        let standing = Standing::default();
        let mut result = call.beside(standing.clone());
        assert!(!result.memory_growing(0, 2 * MIB, None).unwrap());
        assert_eq!(standing.now(), Stands::Fleeting);
        assert!(result.memory_growing(0, MIB, None).unwrap());
        assert!(!call.memory_growing(3 * MIB, 4 * MIB, None).unwrap());
        drop(result);
        let grown = call.memory_growing(3 * MIB, 4 * MIB, None).unwrap();
        assert!(grown, "what the other held is free again");
    }

    #[test]
    fn a_table_grows_as_far_as_it_says() {
        let mut held = Held::within(Heap::LEAST, Standing::default());
        assert!(held.table_growing(0, 9, None).unwrap());
        assert!(held.table_growing(0, 9, Some(9)).unwrap());
        assert!(!held.table_growing(0, 10, Some(9)).unwrap());
    }
}
