//! Waiting for what another thread may have for long.
//!
//! A replica moves on to a state it took under its locks, which takes
//! seconds for a large one. A thread that carries more than the caller, as
//! those of an asynchronous runtime do, has to say so before it waits that
//! long: else all it carries waits as well, up to every connection of the
//! node.

use std::time::Duration;

use parking_lot::{Mutex, MutexGuard, RwLock, RwLockReadGuard};

/// How long a thread waits before it says so: longer than nearly every step
/// of a replica takes, and too short for anything else to suffer from.
const SOON: Duration = Duration::from_millis(1);

/// How a thread waits for a lock.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// Does what it is given, a wait that may be long.
    stall: fn(&mut dyn FnMut()),
}

impl Patience {
    /// That of threads that have `stall` do their long waits.
    #[must_use]
    pub const fn new(stall: fn(&mut dyn FnMut())) -> Self {
        Self { stall }
    }

    /// Locks `mutex`.
    pub fn lock<T>(self, mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        self.wait(|| mutex.try_lock_for(SOON), || mutex.lock())
    }

    /// Locks `lock` to read.
    pub fn read<T>(self, lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
        self.wait(|| lock.try_read_for(SOON), || lock.read())
    }

    /// What `soon` comes to, or else `long`.
    fn wait<G>(self, soon: impl FnOnce() -> Option<G>, long: impl Fn() -> G) -> G {
        soon().unwrap_or_else(|| {
            let mut got = None;
            (self.stall)(&mut || got = Some(long()));
            got.unwrap_or_else(long)
        })
    }
}

/// One of threads that carry nothing else.
impl Default for Patience {
    fn default() -> Self {
        Self::new(|wait| wait())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc::{Sender, channel};
    use std::thread;

    use parking_lot::{Mutex, RwLock};

    use super::Patience;

    thread_local! {
        /// How many long waits this thread said it has.
        static STALLS: Cell<usize> = const { Cell::new(0) };
        /// Whom it tells of each.
        static TELL: RefCell<Option<Sender<()>>> = const { RefCell::new(None) };
    }

    fn counted(wait: &mut dyn FnMut()) {
        STALLS.set(STALLS.get().saturating_add(1));
        wait();
    }

    #[test]
    fn what_is_free_takes_no_long_wait() {
        let patience = Patience::new(counted);
        assert_eq!(*patience.lock(&Mutex::new(1)), 1);
        assert_eq!(*patience.read(&RwLock::new(2)), 2);
        assert_eq!(STALLS.get(), 0);
    }

    #[test]
    fn a_long_wait_is_told_of() {
        let (mutex, lock) = (Mutex::new(1), RwLock::new(2));
        let (held, holds) = channel();
        // Lets go of each only once the wait for it is a long one.
        let (tell, told) = channel::<()>();
        thread::scope(|scope| {
            let (mutex, lock) = (&mutex, &lock);
            let _holder = scope.spawn(move || {
                let guards = (mutex.lock(), lock.write());
                held.send(()).unwrap();
                told.recv().unwrap();
                drop(guards.0);
                told.recv().unwrap();
                drop(guards.1);
            });
            holds.recv().unwrap();
            TELL.set(Some(tell));
            let patience = Patience::new(|wait| {
                TELL.with_borrow(|whom| whom.as_ref().unwrap().send(()).unwrap());
                counted(wait);
            });
            assert_eq!(*patience.lock(mutex), 1);
            assert_eq!(STALLS.get(), 1);
            assert_eq!(*patience.read(lock), 2);
            assert_eq!(STALLS.get(), 2);
        });
    }

    #[test]
    fn a_wait_that_is_left_out_is_made_all_the_same() {
        let patience = Patience::new(|_| {});
        assert_eq!(patience.wait(|| None, || 3), 3);
        assert_eq!(patience.wait(|| Some(4), || 3), 4);
    }
}
