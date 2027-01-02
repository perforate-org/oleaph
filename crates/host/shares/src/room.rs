//! How much memory one piece of work may take.
//!
//! What a query holds at once has a bound: its rows after each step and as
//! a step gathers them, and what it read and wrote of the graph, the edges that it
//! goes along among that. That
//! is counted as it grows, so a query that comes to too much fails, and what
//! else the process does goes on. As `CockroachDB` has its operators grow accounts
//! that take from a pool of the node, a piece at a time.
//!
//! What it does not count is what one row takes on its way to where it is
//! counted, what is on its way from the graph, which has a bound of its own where
//! that is edges, the list of the vertices that a query begins with, and less than
//! a [piece](PIECE) of each that holds something.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::{Full, Hold};

/// The most bytes that one query holds at once.
const MOST: usize = 536_870_912;

/// So many bytes are taken of what others share at a time.
const PIECE: usize = 65_536;

/// The memory that a query may take. Each clone is of the same.
#[derive(Debug, Clone)]
pub struct Room(Arc<Mutex<Taken>>);

#[derive(Debug)]
struct Taken {
    most: usize,
    bytes: usize,
    /// What others share, if it is to be of that.
    shared: Option<Box<dyn Hold>>,
}

impl Taken {
    /// Has it be so many `bytes`.
    fn hold(&mut self, bytes: usize) -> Result<(), Full> {
        if bytes > self.most {
            return Err(Full);
        }
        if let Some(shared) = &mut self.shared {
            shared.reserve(bytes)?;
        }
        self.bytes = bytes;
        Ok(())
    }
}

/// As much as one query may take, whatever others do.
impl Default for Room {
    fn default() -> Self {
        Self::of(MOST, None)
    }
}

impl Room {
    /// As much as one query may take, of what `shared` holds for whoever asks it.
    #[must_use]
    pub fn sharing(shared: impl Hold + 'static) -> Self {
        Self::of(MOST, Some(Box::new(shared)))
    }

    /// As much again, of what the same share.
    #[must_use]
    pub fn another(&self) -> Self {
        let taken = self.0.lock();
        let shared = taken.shared.as_ref().map(|shared| shared.beside());
        Self::of(taken.most, shared)
    }

    fn of(most: usize, shared: Option<Box<dyn Hold>>) -> Self {
        Self(Arc::new(Mutex::new(Taken {
            most,
            bytes: 0,
            shared,
        })))
    }

    /// Room for no more than `most` bytes, whatever others do.
    #[must_use]
    pub fn for_most(most: usize) -> Self {
        Self::of(most, None)
    }

    /// How many bytes are taken.
    #[must_use]
    pub fn taken(&self) -> usize {
        self.0.lock().bytes
    }

    /// Nothing yet, in here.
    #[must_use]
    pub fn keep(&self) -> Lease {
        Lease {
            room: self.clone(),
            counted: 0,
            bytes: 0,
            owed: 0,
        }
    }

    /// So many `bytes`, in here.
    ///
    /// # Errors
    ///
    /// When there is no room for that.
    pub fn take(&self, bytes: usize) -> Result<Lease, Full> {
        let mut lease = self.keep();
        lease.hold(bytes)?;
        Ok(lease)
    }
}

/// How much of a [`Room`] something takes, until it is dropped.
#[derive(Debug)]
pub struct Lease {
    room: Room,
    /// What of it the room knows of: all but less than a [`PIECE`].
    counted: usize,
    bytes: usize,
    /// What it is to take, and has not yet.
    owed: usize,
}

impl Lease {
    /// Takes so many `bytes` from now on, instead of what it took. When there is
    /// no room for that, it takes what it took.
    ///
    /// # Errors
    ///
    /// When there is no room for that.
    pub fn hold(&mut self, bytes: usize) -> Result<(), Full> {
        let counted = bytes.saturating_sub(bytes.checked_rem(PIECE).unwrap_or(0));
        if counted != self.counted {
            let mut taken = self.room.0.lock();
            let others = taken.bytes.saturating_sub(self.counted);
            taken.hold(others.saturating_add(counted))?;
            drop(taken);
            self.counted = counted;
        }
        self.bytes = bytes;
        Ok(())
    }

    /// What it takes its memory of.
    #[must_use]
    pub fn room(&self) -> Room {
        self.room.clone()
    }

    /// Nothing yet, in the same room.
    #[must_use]
    pub fn beside(&self) -> Self {
        self.room.keep()
    }

    /// Takes so many `bytes` more.
    ///
    /// # Errors
    ///
    /// When there is no room for that.
    pub fn add(&mut self, bytes: usize) -> Result<(), Full> {
        self.hold(self.bytes.saturating_add(bytes))
    }

    /// How many bytes it takes, and is to take.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes.saturating_add(self.owed)
    }

    /// Takes so many `bytes` more, which are there already: whether there is room
    /// for them is for [`Self::settle`] to say.
    pub fn owe(&mut self, bytes: usize) {
        self.owed = self.owed.saturating_add(bytes);
        if self.owed >= PIECE {
            let _is_later = self.settle();
        }
    }

    /// Takes so many `bytes` less.
    pub fn spare(&mut self, bytes: usize) {
        let left = self.bytes().saturating_sub(bytes);
        let taken = left.min(self.bytes);
        // There is always room for less.
        let _less = self.hold(taken);
        self.owed = left.saturating_sub(taken);
    }

    /// Takes what it [owes](Self::owe), if there is room for it.
    ///
    /// # Errors
    ///
    /// When there is no room for that.
    pub fn settle(&mut self) -> Result<(), Full> {
        self.add(self.owed)?;
        self.owed = 0;
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // There is always room for less.
        let _less = self.hold(0);
    }
}

/// As much again, whether there is room for it or not: what is cloned is
/// there twice.
impl Clone for Lease {
    fn clone(&self) -> Self {
        let mut again = self.beside();
        again.owe(self.bytes());
        again
    }
}

/// Nothing, in a room of its own.
impl Default for Lease {
    fn default() -> Self {
        Room::default().keep()
    }
}

#[cfg(test)]
mod tests {
    use super::{PIECE, Room};
    use crate::{Full, Portion, Store};

    #[test]
    fn there_is_room_for_the_most_and_not_for_more() {
        let room = Room::for_most(2 * PIECE);
        let mut one = room.take(PIECE).unwrap();
        let mut other = room.keep();
        assert_eq!(other.add(PIECE), Ok(()));
        // Less than a piece of each is not counted.
        assert_eq!(other.add(PIECE - 1), Ok(()));
        assert_eq!(other.add(1), Err(Full));
        assert_eq!([room.taken(), other.bytes()], [2 * PIECE, 2 * PIECE - 1]);
        // What one leaves is there for the other.
        one.hold(0).unwrap();
        assert_eq!(other.add(1), Ok(()));
        assert_eq!(room.taken(), 2 * PIECE);
        drop(other);
        assert_eq!(room.taken(), 0);
        drop(one);
        assert_eq!(room.taken(), 0);
    }

    //= docs/protection.md#memory-for-requests
    //# One query holds at most 512 MiB, and so does one transaction.
    #[test]
    fn one_takes_half_a_gibibyte_at_most() {
        let ample = Store::of(usize::MAX).load(1, Portion::Same);
        let first = [Room::default(), Room::sharing(ample)];
        let more = first.each_ref().map(Room::another);
        let most = 512 << 20;
        for room in first.into_iter().chain(more) {
            assert!(room.take(most).is_ok());
            assert!(matches!(room.take(most + PIECE), Err(Full)));
        }
    }

    #[test]
    fn what_is_owed_is_taken_when_it_is_settled() {
        let room = Room::for_most(2 * PIECE);
        let mut lease = room.keep();
        lease.owe(PIECE - 1);
        assert_eq!([room.taken(), lease.bytes()], [0, PIECE - 1]);
        // By the piece at once, if there is room.
        lease.owe(1);
        assert_eq!([room.taken(), lease.bytes()], [PIECE, PIECE]);
        assert_eq!(lease.settle(), Ok(()));
        lease.owe(PIECE + 1);
        lease.owe(PIECE);
        assert_eq!([room.taken(), lease.bytes()], [2 * PIECE, 3 * PIECE + 1]);
        assert_eq!(lease.settle(), Err(Full));
        // It is owed still.
        assert_eq!(lease.settle(), Err(Full));
    }

    #[test]
    fn what_is_cloned_is_there_twice() {
        let room = Room::for_most(3 * PIECE);
        let mut one = room.take(PIECE).unwrap();
        one.owe(1);
        let mut other = one.clone();
        assert_eq!([room.taken(), other.bytes()], [2 * PIECE, PIECE + 1]);
        assert!(std::sync::Arc::ptr_eq(&other.room.0, &room.0));
        assert_eq!(other.add(2 * PIECE), Err(Full));
        drop(one);
        assert_eq!(room.taken(), PIECE);
        assert_eq!(other.room().taken(), room.taken(), "of the same room");
    }

    #[test]
    fn a_room_that_is_shared_has_what_the_others_leave() {
        let store = Store::of(4 * PIECE);
        let [room, others] = [1, 2].map(|whom| Room::sharing(store.load(whom, Portion::Same)));
        let mut lease = room.take(2 * PIECE).unwrap();
        assert_eq!(store.held(), 2 * PIECE);
        assert_eq!(lease.add(PIECE), Err(Full));
        let other = others.take(PIECE).unwrap();
        assert!(matches!(others.take(PIECE), Err(Full)));
        assert_eq!(store.held(), 3 * PIECE);
        drop((lease, room));
        assert_eq!(store.held(), PIECE);
        drop((other, others));
        assert_eq!(store.held(), 0);
    }
}
