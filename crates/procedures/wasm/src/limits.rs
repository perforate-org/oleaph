//! How much memory a call may take, and the engine configuration that keeps
//! every replica's run of it the same.

use std::num::NonZeroU32;

use wasmtime::{Config, InstanceAllocationStrategy, PoolingAllocationConfig};

/// How much memory each call may take, and how many may run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    memory: usize,
    instances: NonZeroU32,
}

/// A procedure's guest stack, and the host's fiber that runs it.
const WASM_STACK: usize = 524_288; // 512 KiB
const FIBER_STACK: usize = 1_048_576; // 1 MiB
/// Memory a finished instance keeps resident and zeroes in place, rather
/// than give back to the kernel and take again: the first pages of most
/// small procedures.
const RESIDENT: usize = 262_144; // 256 KiB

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
            .linear_memory_keep_resident(RESIDENT.min(self.memory))
            .table_keep_resident(RESIDENT);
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
