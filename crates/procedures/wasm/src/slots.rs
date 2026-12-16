//! Room for the instances of calls that run at once.
//!
//! The pool of instances is fixed: a call that found it full would fail
//! on one replica and not on another, so a call waits for room instead.

use std::num::NonZeroU32;
use std::sync::{Condvar, Mutex, PoisonError};

/// How many more calls may run at once.
#[derive(Debug)]
pub(crate) struct Slots {
    free: Mutex<u32>,
    freed: Condvar,
}

impl Slots {
    /// Room for `count` calls at once.
    pub(crate) const fn new(count: NonZeroU32) -> Self {
        Self {
            free: Mutex::new(count.get()),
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

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::Slots;

    /// Whether a call could take room from `slots` within a second, on a
    /// thread of its own so that a wait that never ends fails the test.
    fn takes(slots: &Arc<Slots>) -> bool {
        let (sent, taken) = mpsc::channel();
        let slots = Arc::clone(slots);
        let _taker = std::thread::spawn(move || {
            let _slot = slots.take();
            let _sent = sent.send(());
        });
        taken.recv_timeout(Duration::from_secs(1)).is_ok()
    }

    #[test]
    fn a_call_waits_for_room_and_gives_it_back() {
        let slots = Arc::new(Slots::new(NonZeroU32::MIN));
        assert!(takes(&slots), "room for one");
        assert!(takes(&slots), "given back");
        let held = slots.take();
        let (sent, taken) = mpsc::channel();
        let waiting = Arc::clone(&slots);
        let _waiter = std::thread::spawn(move || {
            let _slot = waiting.take();
            let _sent = sent.send(());
        });
        assert!(
            taken.recv_timeout(Duration::from_millis(100)).is_err(),
            "full"
        );
        drop(held);
        assert!(taken.recv_timeout(Duration::from_secs(1)).is_ok(), "freed");
    }
}
