//! The slots of the pages a server keeps in memory, those asked for most
//! ([`Room`]).

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use super::address::Name;
use super::room::Room;
use super::slot::Slot;

/// About what a slot takes besides its page.
pub(super) const SLOT: usize = 512;

/// How long nobody asks for a page of an app that gives way first.
const IDLE: Duration = Duration::from_secs(3600);

/// The slots, each by the name of its page.
#[derive(Debug)]
pub(crate) struct Shelf(Mutex<Room<Arc<Slot>>>);

impl Shelf {
    /// None yet, and `most` bytes of them at most.
    pub(super) fn new(most: usize) -> Self {
        Self(Mutex::new(Room::new(most, IDLE)))
    }

    /// The slot of the page `name`, if there is one, now used once more.
    pub(super) fn find(&self, name: &Name) -> Option<Arc<Slot>> {
        self.0.lock().find(name).cloned()
    }

    /// The slot of the page `name`, an empty one unless there is one.
    pub(super) fn place(&self, name: &Name) -> Arc<Slot> {
        let mut room = self.0.lock();
        if let Some(slot) = room.find(name) {
            return Arc::clone(slot);
        }
        let slot = Arc::new(Slot::default());
        room.put(name, Arc::clone(&slot), SLOT);
        let _gone = room.shrink();
        slot
    }

    /// Notes that the page in `slot`, of the page `name`, takes `size` bytes
    /// now, or that there is none, which leaves the slot out. Another slot
    /// that came to stand there stays as it is.
    pub(super) fn weigh(&self, name: &Name, slot: &Arc<Slot>, size: Option<usize>) {
        let mut room = self.0.lock();
        if room
            .peek(name)
            .is_some_and(|there| !Arc::ptr_eq(there, slot))
        {
            return;
        }
        match size {
            Some(size) => room.put(name, Arc::clone(slot), size.saturating_add(SLOT)),
            None => room.take(name),
        }
        let _gone = room.shrink();
    }
}

#[cfg(test)]
impl Shelf {
    /// How many bytes what it holds takes.
    pub(super) fn size(&self) -> usize {
        self.0.lock().size()
    }

    /// Whether a slot stands for the page `name`, without using it.
    pub(super) fn holds(&self, name: &Name) -> bool {
        self.0.lock().peek(name).is_some()
    }
}
