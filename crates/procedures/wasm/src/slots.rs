//! Room for the instances of calls that run at once.
//!
//! The pool of instances is fixed: a call that found it full would fail
//! on one replica and not on another, so a call waits for room instead.

use std::sync::{Condvar, Mutex, PoisonError};

/// How many more calls may run at once.
#[derive(Debug)]
pub(crate) struct Slots {
    free: Mutex<u32>,
    freed: Condvar,
}

impl Slots {
    /// Room for `count` calls at once.
    pub(crate) const fn new(count: u32) -> Self {
        Self {
            free: Mutex::new(count),
            freed: Condvar::new(),
        }
    }

    /// Room for one call, once there is: it is given back when dropped.
    pub(crate) fn take(&self) -> Slot<'_> {
        let free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        let mut free = self
            .freed
            .wait_while(free, |free| *free == 0)
            .unwrap_or_else(PoisonError::into_inner);
        *free = free.saturating_sub(1);
        drop(free);
        Slot { slots: self }
    }
}

/// Room for one call while it runs.
#[derive(Debug)]
pub(crate) struct Slot<'slots> {
    slots: &'slots Slots,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        {
            let mut free = self
                .slots
                .free
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *free = free.saturating_add(1);
        }
        self.slots.freed.notify_one();
    }
}
