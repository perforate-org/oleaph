//! The slots of the pages a server keeps, those used last.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use parking_lot::Mutex;

use super::address::Address;
use super::slot::Slot;

/// The most bytes of pages a server keeps.
const MOST: usize = 64 << 20;

/// About what a slot takes besides its address and its page.
pub(super) const SLOT: usize = 512;

/// The slots, each by the address of its page.
#[derive(Debug)]
pub(crate) struct Shelf {
    most: usize,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    slots: HashMap<Arc<Address>, Place>,
    /// The addresses, by when each was used last.
    used: BTreeMap<u64, Arc<Address>>,
    /// How often a slot was used.
    uses: u64,
    /// The bytes of all of them.
    size: usize,
}

/// Where a slot stands.
#[derive(Debug)]
struct Place {
    slot: Arc<Slot>,
    used: u64,
    size: usize,
}

impl Default for Shelf {
    fn default() -> Self {
        Self::new(MOST)
    }
}

impl Shelf {
    /// None yet, and `most` bytes of them at most.
    pub(super) fn new(most: usize) -> Self {
        Self {
            most,
            state: Mutex::default(),
        }
    }

    /// The slot at `address`, if there is one, now used last.
    pub(super) fn find(&self, address: &Arc<Address>) -> Option<Arc<Slot>> {
        self.state.lock().touch(address)
    }

    /// The slot at `address`, an empty one unless there is one.
    pub(super) fn place(&self, address: &Arc<Address>) -> Arc<Slot> {
        let mut state = self.state.lock();
        if let Some(slot) = state.touch(address) {
            return slot;
        }
        let slot = Arc::new(Slot::default());
        state.put(address, Arc::clone(&slot), 0);
        state.shrink(self.most);
        slot
    }

    /// Notes that the page in `slot`, at `address`, takes `size` bytes now,
    /// or that there is none, which leaves the slot out. Another slot that
    /// came to stand there stays as it is.
    pub(super) fn weigh(&self, address: &Arc<Address>, slot: &Arc<Slot>, size: Option<usize>) {
        let mut state = self.state.lock();
        state.weigh(address, slot, size);
        state.shrink(self.most);
    }
}

#[cfg(test)]
impl Shelf {
    /// How many bytes what it holds takes.
    pub(super) fn size(&self) -> usize {
        self.state.lock().size
    }
}

impl State {
    fn touch(&mut self, address: &Arc<Address>) -> Option<Arc<Slot>> {
        let place = self.slots.get_mut(address)?;
        self.uses = self.uses.saturating_add(1);
        if let Some(named) = self.used.remove(&place.used) {
            let _none = self.used.insert(self.uses, named);
        }
        place.used = self.uses;
        Some(Arc::clone(&place.slot))
    }

    /// Puts `slot`, whose page takes `size` bytes, at `address`, where none
    /// stands.
    fn put(&mut self, address: &Arc<Address>, slot: Arc<Slot>, size: usize) {
        self.uses = self.uses.saturating_add(1);
        let size = size.saturating_add(address.size()).saturating_add(SLOT);
        self.size = self.size.saturating_add(size);
        let used = self.uses;
        let _unused = self.used.insert(used, Arc::clone(address));
        let place = Place { slot, used, size };
        let _none = self.slots.insert(Arc::clone(address), place);
    }

    fn weigh(&mut self, address: &Arc<Address>, slot: &Arc<Slot>, size: Option<usize>) {
        let stands = self.slots.get(address);
        if stands.is_some_and(|place| !Arc::ptr_eq(&place.slot, slot)) {
            return;
        }
        self.take(address);
        if let Some(size) = size {
            self.put(address, Arc::clone(slot), size);
        }
    }

    /// Takes the slot at `address` away, if there is one.
    fn take(&mut self, address: &Arc<Address>) {
        if let Some(place) = self.slots.remove(address) {
            let _address = self.used.remove(&place.used);
            self.size = self.size.saturating_sub(place.size);
        }
    }

    /// Takes away those not used for longest until the rest takes `most`
    /// bytes at most.
    fn shrink(&mut self, most: usize) {
        while self.size > most {
            let Some((_, address)) = self.used.pop_first() else {
                return;
            };
            self.take(&address);
        }
    }
}
