//! How much a call may take, and the engine configuration that keeps
//! every replica's run of it the same.

use std::num::NonZeroU32;

use wasmtime::{Config, InstanceAllocationStrategy, PoolingAllocationConfig};

/// How much each call may take, and how many may run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    fuel: u64,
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
    /// Calls of up to `fuel` units each (an instruction is about one),
    /// with up to `memory` bytes of linear memory, `instances` of them at
    /// once: one more waits for one to end.
    #[must_use]
    pub const fn new(fuel: u64, memory: usize, instances: NonZeroU32) -> Self {
        Self {
            fuel,
            memory,
            instances,
        }
    }

    /// The fuel a call may burn.
    #[must_use]
    pub const fn fuel(&self) -> u64 {
        self.fuel
    }

    /// The bytes of linear memory a call may hold.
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
        let mut pool = PoolingAllocationConfig::default();
        let _pooled = pool
            .total_component_instances(instances)
            .total_core_instances(instances.saturating_mul(CORE_PER_COMPONENT))
            .total_memories(instances.saturating_mul(MEMORIES_PER_COMPONENT))
            .total_tables(instances.saturating_mul(TABLES_PER_COMPONENT))
            .total_stacks(instances)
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

/// What one component instance may hold of each kind: a component made
/// by `wasm-tools component new` from one core module holds a few core
/// instances (the module and its adapters' shims), one memory and a few
/// tables.
const CORE_PER_COMPONENT: u32 = 8;
const MEMORIES_PER_COMPONENT: u32 = 2;
const TABLES_PER_COMPONENT: u32 = 4;

impl Default for Limits {
    /// A hundred million fuel, 16 MiB of memory, 64 calls at once.
    fn default() -> Self {
        Self::new(
            100_000_000,
            16 << 20,
            NonZeroU32::new(64).unwrap_or(NonZeroU32::MIN),
        )
    }
}
