//! How much memory a call may take, and the engine configuration that keeps
//! every replica's run of it the same.

use std::num::NonZeroU32;

use wasmtime::{Config, Enabled, InstanceAllocationStrategy, PoolingAllocationConfig};

/// How much memory each call may take, and how many may run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    memory: usize,
    instances: NonZeroU32,
}

/// A procedure's guest stack, and the host's fiber that runs it.
const WASM_STACK: usize = 524_288; // 512 KiB
const FIBER_STACK: usize = 1_048_576; // 1 MiB

/// Which pages of a finished instance's memory are written back in place for
/// the next one, rather than given to the kernel and taken from it again, a
/// fault each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resetting {
    /// Those the call wrote, wherever they lie: the kernel tells which
    /// (`PAGEMAP_SCAN`, Linux 6.7).
    Written,
    /// The first ones, written or not.
    First,
}

impl Resetting {
    /// How this machine's kernel lets memory be reset.
    fn here() -> Self {
        if PoolingAllocationConfig::is_pagemap_scan_available() {
            Self::Written
        } else {
            Self::First
        }
    }

    /// The bytes of a memory of `memory` bytes that are written back. A
    /// request to an Express app writes about 2 MiB of its memory, and it
    /// costs nothing to an app that writes less. Of the first pages each
    /// call pays for all: they are what most small procedures use.
    fn resident(self, memory: usize) -> usize {
        let most: usize = match self {
            Self::Written => 4 << 20,
            Self::First => 256 << 10,
        };
        most.min(memory)
    }
}

/// The bytes of a finished instance's tables that are written back in place.
const TABLES_RESIDENT: usize = 262_144; // 256 KiB

impl Limits {
    /// Calls with up to `memory` bytes in each linear memory, `instances` of
    /// them at once: one more waits for one to end. An app has one, and the
    /// query engine it carries another. The fuel a call may
    /// burn is its shard's, which [`oleaph_storage::Body::fuel`] gives.
    #[must_use]
    pub const fn new(memory: usize, instances: NonZeroU32) -> Self {
        Self { memory, instances }
    }

    /// The bytes each linear memory of a call may hold.
    #[must_use]
    pub const fn memory(&self) -> usize {
        self.memory
    }

    /// How many calls may run at once.
    #[must_use]
    pub const fn instances(&self) -> NonZeroU32 {
        self.instances
    }

    /// The engine's configuration: deterministic, metered, pooled.
    pub(crate) fn config(&self) -> Config {
        let instances = self.instances.get();
        let components = instances.saturating_mul(COMPONENTS_PER_CALL);
        let mut pool = PoolingAllocationConfig::default();
        let _pooled = pool
            .total_component_instances(components)
            .total_core_instances(components.saturating_mul(CORE_PER_COMPONENT))
            .total_memories(components.saturating_mul(MEMORIES_PER_COMPONENT))
            .total_tables(components.saturating_mul(TABLES_PER_COMPONENT))
            .total_stacks(components)
            .max_memory_size(self.memory)
            .linear_memory_keep_resident(Resetting::here().resident(self.memory))
            .table_keep_resident(TABLES_RESIDENT)
            .pagemap_scan(Enabled::Auto);
        let mut config = Config::new();
        let _configured = config
            .consume_fuel(true)
            .cranelift_nan_canonicalization(true)
            .relaxed_simd_deterministic(true)
            .max_wasm_stack(WASM_STACK)
            .async_stack_size(FIBER_STACK)
            .memory_reservation(u64::try_from(self.memory).unwrap_or(u64::MAX))
            .allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
        config
    }
}

/// The components one call runs at most, each on a stack of its own: its
/// app's, and the engine the app carries.
const COMPONENTS_PER_CALL: u32 = 2;
/// What one component instance may hold of each kind: a component made
/// by `wasm-tools component new` from one core module holds a few core
/// instances (the module and its adapters' shims), one memory and a few
/// tables.
const CORE_PER_COMPONENT: u32 = 8;
const MEMORIES_PER_COMPONENT: u32 = 2;
const TABLES_PER_COMPONENT: u32 = 4;

impl Default for Limits {
    /// 32 MiB of memory, 64 calls at once. An Express app starts with 16 or
    /// 17 MiB in use, and its engine takes more a megabyte at a time.
    fn default() -> Self {
        Self::new(32 << 20, NonZeroU32::new(64).unwrap_or(NonZeroU32::MIN))
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use wasm_encoder::{
        ConstExpr, DataSection, ExportKind, ExportSection, MemorySection, MemoryType,
    };
    use wasmtime::{Engine, Instance, Module, Store};

    use super::{Limits, Resetting};

    /// A page of a machine's memory.
    const PAGE: usize = 4096;

    #[test]
    fn a_memory_is_written_back_as_far_as_that_costs_less() {
        let resident = |resetting: Resetting| [100, 32 << 20].map(|most| resetting.resident(most));
        assert_eq!(
            resident(Resetting::Written),
            [100, 4 << 20],
            "what it wrote"
        );
        assert_eq!(resident(Resetting::First), [100, 256 << 10], "whatever");
    }

    /// A module of a memory of 16 MiB that begins with `data` at `at`.
    fn holding(at: i32, data: &[u8]) -> Vec<u8> {
        let mut memories = MemorySection::new();
        let _memory = memories.memory(MemoryType {
            minimum: 256,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        let mut exports = ExportSection::new();
        let _export = exports.export("memory", ExportKind::Memory, 0);
        let mut held = DataSection::new();
        let _data = held.active(0, &ConstExpr::i32_const(at), data.iter().copied());
        let mut module = wasm_encoder::Module::new();
        let _module = module.section(&memories).section(&exports).section(&held);
        module.finish()
    }

    #[test]
    fn every_call_finds_the_memory_its_component_begins_with() {
        let limits = Limits::new(32 << 20, NonZeroU32::MIN);
        let engine = Engine::new(&limits.config()).unwrap();
        let module = Module::new(&engine, holding(5000, &[7; 3 * PAGE])).unwrap();
        let mut begun = Vec::new();
        // Less than is written back in place, and more: scattered, and the
        // whole of it.
        for step in [64 * PAGE, 2 * PAGE, PAGE, PAGE] {
            let mut store = Store::new(&engine, ());
            let instance = Instance::new(&mut store, &module, &[]).unwrap();
            let memory = instance.get_memory(&mut store, "memory").unwrap();
            let bytes = memory.data_mut(&mut store);
            begun.push(bytes.to_vec());
            for byte in bytes.iter_mut().step_by(step) {
                *byte = 9;
            }
        }
        let first = begun.first().unwrap();
        let data = &first[5000..5000 + 3 * PAGE];
        assert!(data.iter().all(|byte| *byte == 7), "its data");
        for later in &begun {
            assert!(later == first, "what a call wrote is gone");
        }
    }
}
