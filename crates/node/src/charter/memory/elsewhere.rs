//! Where there are no control groups to ask, what the machine has.

use std::num::NonZeroU64;

use sysinfo::{MemoryRefreshKind, RefreshKind, System};

pub(super) fn usable() -> Option<u64> {
    let memory = MemoryRefreshKind::nothing().with_ram();
    let system = System::new_with_specifics(RefreshKind::nothing().with_memory(memory));
    NonZeroU64::new(system.total_memory()).map(NonZeroU64::get)
}
