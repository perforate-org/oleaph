//! How much the heights that wait to be applied take at most.
//!
//! The consensus hands over the heights it commits, and does not wait for
//! them to run: a member that catches up commits hundreds at once, and one
//! that stood still for as long as they take would fall behind again, and
//! lose the others' connections. So as much may wait as a member can hold
//! with ease, and only past that does the consensus wait.

use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

/// How many bytes may wait.
const MOST: usize = 64 << 20;

/// How many bytes a height counts for at the least: about a thousand that
/// run little may wait.
const LEAST: usize = 64 << 10;

/// The room for the heights that wait, which those who hand them over and
/// who runs them share.
#[derive(Debug, Clone)]
pub(super) struct Room(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    /// How many bytes more may wait.
    left: Mutex<usize>,
    /// Some was given back.
    freed: Condvar,
}

impl Room {
    /// All the room there is.
    pub(super) fn new() -> Self {
        Self(Arc::new(Shared {
            left: Mutex::new(MOST),
            freed: Condvar::new(),
        }))
    }

    /// Takes room for a height of `size` bytes, waiting for those before it
    /// when there is none: one alone has room, however long.
    pub(super) fn take(&self, size: usize) {
        let need = needs(size);
        let mut left = self.0.left.lock();
        self.0.freed.wait_while(&mut left, |left| (*left).lt(&need));
        *left = left.saturating_sub(need);
    }

    /// Gives back what a height of `size` bytes took.
    pub(super) fn give(&self, size: usize) {
        let mut left = self.0.left.lock();
        *left = left.saturating_add(needs(size));
        drop(left);
        let _woken = self.0.freed.notify_all();
    }

    /// Room for all once this is dropped: nobody runs any more.
    pub(super) fn until_dropped(&self) -> Clearing {
        Clearing(self.clone())
    }
}

/// What a height of `size` bytes counts for.
fn needs(size: usize) -> usize {
    size.clamp(LEAST, MOST)
}

/// Makes room for all as it is dropped, however its holder ended.
#[derive(Debug)]
pub(super) struct Clearing(Room);

impl Drop for Clearing {
    fn drop(&mut self) {
        let Self(Room(shared)) = self;
        *shared.left.lock() = usize::MAX;
        let _woken = shared.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::{LEAST, MOST, Room};

    /// Takes room for `size` bytes on another thread, and tells once it has.
    fn taking(room: &Room, size: usize) -> mpsc::Receiver<()> {
        let (tell, told) = mpsc::channel();
        let room = room.clone();
        let _thread = thread::spawn(move || {
            room.take(size);
            let _heard = tell.send(());
        });
        told
    }

    /// Takes room for `size` bytes, of which there is as much.
    fn takes(room: &Room, size: usize) {
        taking(room, size).recv_timeout(PATIENCE).unwrap();
    }

    const SOON: Duration = Duration::from_millis(50);
    const PATIENCE: Duration = Duration::from_secs(30);

    #[test]
    fn a_height_waits_for_those_before_it_once_they_take_all_the_room() {
        let room = Room::new();
        takes(&room, MOST - LEAST);
        // One that runs little counts for the least, and fits.
        takes(&room, 1);
        let next = taking(&room, 1);
        assert!(next.recv_timeout(SOON).is_err(), "it has no room");
        room.give(1);
        next.recv_timeout(PATIENCE).unwrap();
        let after = taking(&room, LEAST + 1);
        room.give(1);
        assert!(after.recv_timeout(SOON).is_err(), "a byte too long");
        room.give(MOST - LEAST);
        after.recv_timeout(PATIENCE).unwrap();
    }

    #[test]
    fn one_alone_has_room_however_long() {
        let room = Room::new();
        takes(&room, MOST + 1);
        let next = taking(&room, 1);
        assert!(next.recv_timeout(SOON).is_err());
        room.give(MOST + 1);
        next.recv_timeout(PATIENCE).unwrap();
    }

    #[test]
    fn nobody_waits_once_none_runs_any_more() {
        let room = Room::new();
        let runs = room.until_dropped();
        takes(&room, MOST);
        let next = taking(&room, 1);
        assert!(next.recv_timeout(SOON).is_err());
        drop(runs);
        next.recv_timeout(PATIENCE).unwrap();
        // Nor do those after it, though none gives any back.
        for _ in 0..3 {
            takes(&room, MOST);
        }
    }
}
