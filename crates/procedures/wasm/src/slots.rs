//! Room for the instances of calls that run at once, and for the memory
//! they may hold.
//!
//! The pool of instances is fixed: a call that found it full would fail
//! on one replica and not on another, so a call waits for room instead.
//! So it does for memory: each takes all it may come to hold before it
//! runs, so that none stops halfway for want of it.

use std::sync::{Condvar, Mutex, PoisonError};

use oleaph_storage::Heap;

use crate::limits::Limits;

/// How many more calls may run at once, and what they may hold.
#[derive(Debug)]
pub(crate) struct Slots {
    room: Mutex<Room>,
    changed: Condvar,
    /// The bytes of all calls together: one that may hold more takes this,
    /// and so runs alone.
    memory: usize,
}

/// What is left for calls, and whose turn it is.
#[derive(Debug)]
struct Room {
    instances: u32,
    memory: usize,
    /// The number the next call that comes takes.
    next: u64,
    /// The number of the call that takes room next: they do in the order
    /// they came, so that small ones do not keep a large one waiting for
    /// good.
    turn: u64,
}

impl Room {
    /// The number of a call that comes now.
    const fn comes(&mut self) -> u64 {
        let number = self.next;
        self.next = number.wrapping_add(1);
        number
    }

    /// Whether it is the turn of the call `number`, and there is room for
    /// it to hold `memory` bytes.
    const fn serves(&self, number: u64, memory: usize) -> bool {
        self.turn == number && self.instances > 0 && self.memory >= memory
    }

    /// Room for `memory` bytes went to the call whose turn it was.
    const fn taken(&mut self, memory: usize) {
        self.turn = self.turn.wrapping_add(1);
        self.instances = self.instances.saturating_sub(1);
        self.memory = self.memory.saturating_sub(memory);
    }

    /// The room for `memory` bytes that a call had came back.
    const fn given_back(&mut self, memory: usize) {
        self.instances = self.instances.saturating_add(1);
        self.memory = self.memory.saturating_add(memory);
    }
}

impl Slots {
    /// Room for the calls `limits` lets run at once.
    pub(crate) const fn new(limits: Limits) -> Self {
        Self {
            room: Mutex::new(Room {
                instances: limits.instances().get(),
                memory: limits.memory(),
                next: 0,
                turn: 0,
            }),
            changed: Condvar::new(),
            memory: limits.memory(),
        }
    }

    /// Room for one call that may hold `heap`, once there is and those that
    /// came before have theirs: it is given back when dropped.
    pub(crate) fn take(&self, heap: Heap) -> Slot<'_> {
        let memory = heap.bytes().min(self.memory);
        let room = self.room.lock().unwrap_or_else(PoisonError::into_inner);
        // The number it takes as it comes, which it is first asked at.
        let mut number = None;
        self.changed
            .wait_while(room, |room| {
                let mine = *number.get_or_insert_with(|| room.comes());
                !room.serves(mine, memory)
            })
            .unwrap_or_else(PoisonError::into_inner)
            .taken(memory);
        // The next in turn may find room too.
        self.changed.notify_all();
        Slot {
            slots: self,
            memory,
        }
    }
}

/// Room for one call while it runs.
#[derive(Debug)]
pub(crate) struct Slot<'slots> {
    slots: &'slots Slots,
    memory: usize,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.slots
            .room
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .given_back(self.memory);
        self.slots.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    use oleaph_storage::Heap;

    use super::{Limits, Slots};

    /// Room for `instances` calls that may hold `mebibytes` together.
    fn slots(mebibytes: usize, instances: u32) -> Arc<Slots> {
        let instances = NonZeroU32::new(instances).unwrap();
        Arc::new(Slots::new(Limits::new(mebibytes << 20, instances)))
    }

    fn heap(mebibytes: u16) -> Heap {
        Heap::new(mebibytes).unwrap()
    }

    /// Hears once a call that may hold `heap` took room from `slots` and
    /// gave it back, on a thread of its own so that a wait that never ends
    /// fails the test.
    fn taking(slots: &Arc<Slots>, heap: Heap) -> Receiver<()> {
        let (sent, taken) = mpsc::channel();
        let slots = Arc::clone(slots);
        let _taker = std::thread::spawn(move || {
            drop(slots.take(heap));
            let _sent = sent.send(());
        });
        taken
    }

    fn comes(taken: &Receiver<()>) -> bool {
        taken.recv_timeout(Duration::from_secs(5)).is_ok()
    }

    fn waits(taken: &Receiver<()>) -> bool {
        taken.recv_timeout(Duration::from_millis(100)).is_err()
    }

    #[test]
    fn a_call_waits_for_an_instance_and_gives_it_back() {
        let slots = slots(8, 1);
        assert!(comes(&taking(&slots, heap(1))), "room for one");
        assert!(comes(&taking(&slots, heap(1))), "given back");
        let held = slots.take(heap(1));
        let waiter = taking(&slots, heap(1));
        assert!(waits(&waiter), "no instance is free");
        drop(held);
        assert!(comes(&waiter), "freed");
    }

    #[test]
    fn a_call_waits_for_the_memory_it_may_hold() {
        let slots = slots(8, 9);
        let held = slots.take(heap(5));
        assert!(comes(&taking(&slots, heap(3))), "what is left");
        let waiter = taking(&slots, heap(4));
        assert!(waits(&waiter), "more than is left");
        drop(held);
        assert!(comes(&waiter), "freed");
        assert!(comes(&taking(&slots, heap(8))), "all of it is back");
    }

    #[test]
    fn a_call_that_may_hold_more_than_there_is_runs_alone() {
        let slots = slots(8, 9);
        let held = slots.take(heap(1));
        let large = taking(&slots, heap(100));
        assert!(waits(&large), "another runs");
        drop(held);
        assert!(comes(&large), "alone");
    }

    #[test]
    fn a_call_does_not_pass_one_that_came_before() {
        let slots = slots(8, 9);
        let held = slots.take(heap(4));
        let large = taking(&slots, heap(8));
        assert!(waits(&large), "too large yet");
        let small = taking(&slots, heap(1));
        assert!(waits(&small), "its turn comes later");
        drop(held);
        assert!(comes(&large) && comes(&small), "one after another");
    }
}
