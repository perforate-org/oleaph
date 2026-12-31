//! Room for the instances of calls that run at once, and for the memory
//! they may hold.
//!
//! The pool of instances is fixed: a call that found it full would fail
//! on one replica and not on another, so a call waits for room instead.
//! So it does for memory: each takes all it may come to hold before it
//! runs, so that none stops halfway for want of it.
//!
//! A shard applies nothing while it waits for a call, so those that only
//! their callers wait for leave some of it to the others. Those take turns at
//! the rest ([`Gate`]), so that a crowd at one app keeps nobody else waiting.

use std::sync::mpsc;
use std::sync::{Condvar, Mutex, PoisonError};

use oleaph_storage::{Awaited, Body};
use oleaph_turns::{Gate, Room as Share, Whose};

use crate::limits::Limits;

/// Room for the calls that run at once.
#[derive(Debug)]
pub(crate) struct Slots {
    all: Pool,
    /// The most of it that calls take which only their callers wait for.
    callers: Gate,
}

/// How many more calls may run at once, and what they may hold.
#[derive(Debug)]
struct Pool {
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
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            all: Pool::new(limits),
            callers: limits.for_callers(),
        }
    }

    /// Room for the call of `body`, once there is and those that came before
    /// have theirs: it is given back when dropped.
    pub(crate) fn take(&self, body: &Body<'_>) -> Slot<'_> {
        let memory = body.heap().bytes();
        let caller = match body.awaited() {
            Awaited::ByCaller(whose) => self.turn(whose, memory),
            Awaited::ByShard | _ => None,
        };
        Slot {
            _caller: caller,
            _all: self.all.take(memory),
        }
    }

    /// Room for a call that is `whose` and may hold `memory` bytes, once its
    /// turn comes.
    fn turn(&self, whose: Whose, memory: usize) -> Option<oleaph_turns::Place> {
        let (told, turn) = mpsc::channel();
        let _asked = self
            .callers
            .ask(whose, Share::new(1, memory), move |place| {
                drop(told.send(place));
            });
        turn.recv().ok()
    }
}

/// Room for one call while it runs.
#[derive(Debug)]
pub(crate) struct Slot<'slots> {
    _caller: Option<oleaph_turns::Place>,
    _all: Place<'slots>,
}

impl Pool {
    const fn new(limits: Limits) -> Self {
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

    /// Room for one call that may hold `memory` bytes, once there is and those
    /// that came before have theirs.
    fn take(&self, memory: usize) -> Place<'_> {
        let memory = memory.min(self.memory);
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
        Place { pool: self, memory }
    }
}

/// Room of a pool that is taken: it is given back when dropped.
#[derive(Debug)]
struct Place<'slots> {
    pool: &'slots Pool,
    memory: usize,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.pool
            .room
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .given_back(self.memory);
        self.pool.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    use oleaph_storage::{Allowance, Awaited, Bodies, Body, Digest, Fuel, Heap, ReadFuel};
    use oleaph_turns::Whose;

    use super::{Limits, Slots};

    /// Room for `instances` calls that may hold `mebibytes` together.
    fn slots(mebibytes: usize, instances: u32) -> Arc<Slots> {
        let instances = NonZeroU32::new(instances).unwrap();
        Arc::new(Slots::new(Limits::new(mebibytes << 20, instances)))
    }

    /// The body of a call that its shard waits for, which may hold
    /// `mebibytes`.
    fn heap(mebibytes: u16) -> Body<'static> {
        let heap = Heap::new(mebibytes).unwrap();
        let allowance = Allowance::new(Fuel::DEFAULT, ReadFuel::DEFAULT, heap, Bodies::DEFAULT);
        Body::new(Digest::component(b""), b"", allowance)
    }

    /// The same, of a call that its caller alone waits for.
    fn asked(mebibytes: u16) -> Body<'static> {
        heap(mebibytes).awaited_so(Awaited::ByCaller(Whose::of(mebibytes)))
    }

    /// Hears once the call of `body` took room from `slots` and
    /// gave it back, on a thread of its own so that a wait that never ends
    /// fails the test.
    fn taking(slots: &Arc<Slots>, body: Body<'static>) -> Receiver<()> {
        let (sent, taken) = mpsc::channel();
        let slots = Arc::clone(slots);
        let _taker = std::thread::spawn(move || {
            drop(slots.take(&body));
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
        let held = slots.take(&heap(1));
        let waiter = taking(&slots, heap(1));
        assert!(waits(&waiter), "no instance is free");
        drop(held);
        assert!(comes(&waiter), "freed");
    }

    #[test]
    fn a_call_waits_for_the_memory_it_may_hold() {
        let slots = slots(8, 9);
        let held = slots.take(&heap(5));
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
        let held = slots.take(&heap(1));
        let large = taking(&slots, heap(100));
        assert!(waits(&large), "another runs");
        drop(held);
        assert!(comes(&large), "alone");
    }

    #[test]
    fn a_call_does_not_pass_one_that_came_before() {
        let slots = slots(8, 9);
        let held = slots.take(&heap(4));
        let large = taking(&slots, heap(8));
        assert!(waits(&large), "too large yet");
        let small = taking(&slots, heap(1));
        assert!(waits(&small), "its turn comes later");
        drop(held);
        assert!(comes(&large) && comes(&small), "one after another");
    }

    //= docs/protection.md#calls-of-apps
    //# **What is being written has a quarter of the room to itself.**
    #[test]
    fn calls_that_only_their_callers_wait_for_leave_room_for_a_shard_s() {
        let slots = slots(8, 9);
        let held = [slots.take(&asked(5)), slots.take(&asked(1))];
        let waiter = taking(&slots, asked(1));
        assert!(waits(&waiter), "three quarters are taken");
        assert!(comes(&taking(&slots, heap(2))), "the rest is a shard's");
        drop(held);
        assert!(comes(&waiter), "freed");
        let of_one = self::slots(8, 1);
        assert!(comes(&taking(&of_one, asked(8))), "all there is to such");
    }

    #[test]
    fn a_crowd_of_calls_leaves_room_to_others() {
        let slots = slots(8, 4);
        let held = slots.take(&asked(1));
        let crowd = taking(&slots, asked(1));
        assert!(waits(&crowd), "as much again is left");
        assert!(comes(&taking(&slots, asked(2))), "to another");
        drop(held);
        assert!(comes(&crowd));
    }
}
