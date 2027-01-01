//! How much memory a call may take, and the engine configuration that keeps
//! every replica's run of it the same.

use std::num::{NonZeroU32, NonZeroUsize};

use oleaph_storage::Heap;
use oleaph_turns::{Gate, Room};
use wasmtime::{Config, Enabled, InstanceAllocationStrategy, PoolingAllocationConfig};

/// How many calls may run at once, and how much memory they may hold
/// together. How much each may is its shard's to say
/// ([`oleaph_storage::Heap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    memory: usize,
    instances: NonZeroU32,
}

/// What the functions under way in a component may weigh together, as
/// `components::depth` counts them, in
/// slots: a mebibyte, at the eight bytes that a slot takes of the stack in
/// most functions.
pub(crate) const MOST: u32 = 131_072;

/// What a function may weigh and go uncounted, if it calls no other.
pub(crate) const LIGHT: u32 = 1024;

/// The most bytes of the machine's stack that a slot stands for, however a
/// function is written. Of the JavaScript engine's 12,000 functions half take
/// 8 bytes or less for each, and none takes more than 40.
const SLOT: usize = 256;

/// The stack that holds all of it, and what the host's own code between two
/// functions takes.
#[expect(
    clippy::as_conversions,
    reason = "`usize::try_from` is not const, and no machine this runs on has fewer than 32 bits"
)]
const WASM_STACK: usize = (MOST as usize + LIGHT as usize) * SLOT;
const FIBER_STACK: usize = WASM_STACK + (512 << 10);
/// What of a stack stays in memory for the next call: more than most use.
const STACK_RESIDENT: usize = 32_768; // 32 KiB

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
    /// Up to `instances` calls at once, as many of them as may hold `memory`
    /// bytes together, each all its shard lets it: one more waits for others
    /// to end. One that may hold more than `memory` runs alone.
    #[must_use]
    pub const fn new(memory: usize, instances: NonZeroU32) -> Self {
        Self { memory, instances }
    }

    /// What [`Limits::default`] gives a machine of `processors`.
    fn on(processors: usize) -> Self {
        let calls = processors.saturating_mul(CALLS_FOR_TWO).div_ceil(2);
        let calls = calls.max(LEAST_CALLS);
        let instances = u32::try_from(calls.max(LEAST_INSTANCES)).unwrap_or(u32::MAX);
        Self::new(
            calls.saturating_mul(Heap::DEFAULT.bytes()),
            NonZeroU32::new(instances).unwrap_or(NonZeroU32::MIN),
        )
    }

    /// What of it calls may take that only their callers wait for: three
    /// quarters, so that a shard, which applies nothing while it waits for a
    /// call, finds room at once, even for one of [`Heap::MOST`] in the memory
    /// of [`Limits::default`].
    pub(crate) fn for_callers(self) -> Gate {
        let instances = usize::try_from(self.instances.get()).unwrap_or(usize::MAX);
        let rest = instances.saturating_sub(instances.div_ceil(4)).max(1);
        let memory = self.memory.saturating_sub(self.memory.div_ceil(4));
        Gate::new(Room::new(rest, memory))
    }

    /// The bytes the calls that run at once may hold together.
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
        // A memory takes addresses for the most a shard may let a call hold,
        // and the machine's memory only for the pages the call touched.
        let most = Heap::MOST.bytes();
        let mut pool = PoolingAllocationConfig::default();
        let _pooled = pool
            .total_component_instances(components)
            .total_core_instances(components.saturating_mul(CORE_PER_COMPONENT))
            .max_core_instances_per_component(CORE_IN_ONE)
            .total_memories(components.saturating_mul(MEMORIES_PER_COMPONENT))
            .total_tables(components.saturating_mul(TABLES_PER_COMPONENT))
            .total_stacks(components)
            .async_stack_keep_resident(STACK_RESIDENT)
            .max_memory_size(most)
            .linear_memory_keep_resident(Resetting::here().resident(most))
            .table_elements(usize::try_from(TABLE_ROOM).unwrap_or(usize::MAX))
            .table_keep_resident(TABLES_RESIDENT)
            .pagemap_scan(Enabled::Auto);
        let mut config = Config::new();
        let _configured = config
            .consume_fuel(true)
            .cranelift_nan_canonicalization(true)
            .relaxed_simd_deterministic(true)
            .max_wasm_stack(WASM_STACK)
            .async_stack_size(FIBER_STACK)
            // What a call that went deep used is given back.
            .async_stack_zeroing(true)
            .memory_reservation(u64::try_from(most).unwrap_or(u64::MAX))
            .allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
        config
    }
}

/// The calls of [`Heap::DEFAULT`] that run at once for every two processors.
/// Of those, three quarters are for calls that only their callers wait for, and
/// whoever has the most of these leaves two fifths to others: what is left for
/// one alone still keeps all processors at work.
const CALLS_FOR_TWO: usize = 5;
/// The calls of [`Heap::DEFAULT`] that run at once on any machine.
const LEAST_CALLS: usize = 16;
/// The calls that run at once on any machine, however little each may hold.
const LEAST_INSTANCES: usize = 64;

/// How deep a call works out results within each other.
pub(crate) const RESULTS_WITHIN: u8 = 3;
/// The components one call runs at most, each on a stack of its own: its
/// app's, and the engine the app carries, for the call itself and for each
/// result within another.
const COMPONENTS_PER_CALL: u32 = 8;
/// What one component instance may hold of each kind: a component made
/// by `wasm-tools component new` from one core module holds a few core
/// instances (the module and its adapters' shims), one memory and a few
/// tables.
const CORE_PER_COMPONENT: u32 = 8;
/// The most core instances that a single one may hold, of all that is left:
/// one that holds more does not run.
pub(crate) const CORE_IN_ONE: u32 = 64;
const MEMORIES_PER_COMPONENT: u32 = 2;
const TABLES_PER_COMPONENT: u32 = 4;
/// The most functions that a table may hold. An app in Go has a slot for each
/// of its functions, and large ones have more than 20,000.
pub(crate) const TABLE_ROOM: u32 = 65_536;

impl Default for Limits {
    /// 64 calls at once, in 2 GiB of memory: sixteen that may each hold
    /// [`Heap::DEFAULT`]. A call holds a processor for as long as it runs,
    /// so a machine of more than six processors runs more: five for every two.
    fn default() -> Self {
        let processors = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        Self::on(processors)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use wasm_encoder::{
        ConstExpr, DataSection, ExportKind, ExportSection, MemorySection, MemoryType,
    };
    use wasmtime::{Engine, Instance, Module, Store};

    use super::{FIBER_STACK, Heap, LIGHT, Limits, MOST, Resetting, SLOT, WASM_STACK};

    /// A page of a machine's memory.
    const PAGE: usize = 4096;

    #[test]
    fn a_stack_holds_the_deepest_call_a_light_function_and_the_hosts_code() {
        let after = |slots: u32| usize::try_from(slots).unwrap() * SLOT;
        assert_eq!(WASM_STACK - after(MOST), after(LIGHT));
        assert_eq!(FIBER_STACK - WASM_STACK, 524_288);
    }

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
    fn a_machine_runs_a_call_on_each_processor() {
        let on = |processors| {
            let limits = Limits::on(processors);
            (limits.memory(), limits.instances().get())
        };
        assert_eq!(on(4), (2 << 30, 64), "2 GiB");
        assert_eq!(on(6), (2 << 30, 64), "as many as fit it");
        assert_eq!(on(7), (18 << 27, 64), "128 MiB each");
        assert_eq!(on(16), (5 << 30, 64));
        assert_eq!(on(96), (30 << 30, 240));
    }

    #[test]
    fn every_call_finds_the_memory_its_component_begins_with() {
        let limits = Limits::new(Heap::DEFAULT.bytes(), NonZeroU32::MIN);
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
