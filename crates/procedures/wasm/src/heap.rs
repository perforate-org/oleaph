//! What bounds the memory a call holds.

use oleaph_storage::Heap;
use wasmtime::ResourceLimiter;

/// Bounds the linear memories of a store together: a component's own, and
/// those of an engine it carries.
///
/// What it answers depends on what the call asked for alone, so every
/// replica gives a call the same.
#[derive(Debug)]
pub(crate) struct Held {
    /// The bytes the memories hold.
    bytes: usize,
    most: usize,
}

impl Held {
    /// None yet, and as much as `heap` lets a call hold at most.
    pub(crate) fn within(heap: Heap) -> Self {
        Self {
            bytes: 0,
            most: heap.bytes(),
        }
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
        let held = self.bytes.saturating_add(desired.saturating_sub(current));
        let fits = held <= self.most;
        if fits {
            self.bytes = held;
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

    const MIB: usize = 1 << 20;

    #[test]
    fn the_memories_of_a_call_count_together() {
        let mut held = Held::within(Heap::new(4).unwrap());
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
    fn a_table_grows_as_far_as_it_says() {
        let mut held = Held::within(Heap::LEAST);
        assert!(held.table_growing(0, 9, None).unwrap());
        assert!(held.table_growing(0, 9, Some(9)).unwrap());
        assert!(!held.table_growing(0, 10, Some(9)).unwrap());
    }
}
