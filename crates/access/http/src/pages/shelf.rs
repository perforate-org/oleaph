//! The slots of the pages a server keeps, those asked for most.
//!
//! It makes room as S3-FIFO does (Yang et al., SOSP 2023). Most pages of a
//! large site are asked for once in a long while, and a crawler asks for each
//! of them once. So a page starts in a small queue, and joins the main one
//! only if it is asked for again before it comes to the end of that, or soon
//! after. It pushes out no page of the main queue until then.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher as _, RandomState};
use std::sync::Arc;

use parking_lot::Mutex;

use super::address::Address;
use super::slot::Slot;

/// The most bytes of pages a server keeps.
const MOST: usize = 64 << 20;

/// About what a slot takes besides its address and its page.
pub(super) const SLOT: usize = 512;

/// The part of the room, one in so many, that the small queue may take when
/// others need it.
const SMALL: usize = 10;

/// How many uses of a page are counted: it goes round the main queue once
/// for each.
const USES: u8 = 3;

/// The slots, each by the address of its page.
#[derive(Debug)]
pub(crate) struct Shelf {
    most: usize,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    slots: HashMap<Arc<Address>, Place>,
    /// How many slots were put in a queue.
    puts: u64,
    small: Queue,
    main: Queue,
    left: Left,
}

/// Where a slot stands.
#[derive(Debug)]
struct Place {
    slot: Arc<Slot>,
    size: usize,
    stage: Stage,
    /// Its number in the queue of its stage.
    number: u64,
    /// How often it was used since it was put there, up to [`USES`].
    uses: u8,
}

/// Which queue a slot is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Small,
    Main,
}

/// Slots in the order they were put in.
#[derive(Debug, Default)]
struct Queue {
    addresses: BTreeMap<u64, Arc<Address>>,
    /// The bytes of all of them.
    size: usize,
}

/// The addresses that left the small queue last, as hashes: one that is
/// asked for again belongs in the main queue. Two of the same hash only put
/// a page there early.
#[derive(Debug, Default)]
struct Left {
    hasher: RandomState,
    /// How many were noted.
    notes: u64,
    /// The hashes, by when each was noted, and the other way round.
    order: BTreeMap<u64, u64>,
    numbers: HashMap<u64, u64>,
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

    /// The slot at `address`, if there is one, now used once more.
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
        self.state.lock().size()
    }

    /// Whether a slot stands at `address`, without using it.
    pub(super) fn holds(&self, address: &Arc<Address>) -> bool {
        self.state.lock().slots.contains_key(address)
    }
}

impl State {
    /// The bytes of all slots.
    const fn size(&self) -> usize {
        self.small.size.saturating_add(self.main.size)
    }

    const fn queue(&mut self, stage: Stage) -> &mut Queue {
        match stage {
            Stage::Small => &mut self.small,
            Stage::Main => &mut self.main,
        }
    }

    fn touch(&mut self, address: &Arc<Address>) -> Option<Arc<Slot>> {
        let place = self.slots.get_mut(address)?;
        place.uses = place.uses.saturating_add(1).min(USES);
        Some(Arc::clone(&place.slot))
    }

    /// Puts `slot`, whose page takes `size` bytes, at `address`, where none
    /// stands.
    fn put(&mut self, address: &Arc<Address>, slot: Arc<Slot>, size: usize) {
        let stage = if self.left.recalls(address) {
            Stage::Main
        } else {
            Stage::Small
        };
        let size = size.saturating_add(address.size()).saturating_add(SLOT);
        let place = Place {
            slot,
            size,
            stage,
            number: 0,
            uses: 0,
        };
        self.enter(Arc::clone(address), place);
    }

    /// Puts `place` last in the queue of its stage.
    fn enter(&mut self, address: Arc<Address>, mut place: Place) {
        self.puts = self.puts.saturating_add(1);
        place.number = self.puts;
        self.queue(place.stage)
            .enter(place.number, Arc::clone(&address), place.size);
        let _none = self.slots.insert(address, place);
    }

    /// Takes the slot at `address` away, if there is one.
    fn take(&mut self, address: &Arc<Address>) -> Option<Place> {
        let place = self.slots.remove(address)?;
        self.queue(place.stage).leave(place.number, place.size);
        Some(place)
    }

    fn weigh(&mut self, address: &Arc<Address>, slot: &Arc<Slot>, size: Option<usize>) {
        let Some(place) = self.slots.get_mut(address) else {
            if let Some(size) = size {
                self.put(address, Arc::clone(slot), size);
            }
            return;
        };
        if !Arc::ptr_eq(&place.slot, slot) {
            return;
        }
        let Some(size) = size else {
            let _place = self.take(address);
            return;
        };
        let size = size.saturating_add(address.size()).saturating_add(SLOT);
        let before = std::mem::replace(&mut place.size, size);
        let stage = place.stage;
        self.queue(stage).weigh(before, size);
    }

    /// Takes slots away until the rest takes `most` bytes at most.
    fn shrink(&mut self, most: usize) {
        while self.size() > most {
            let small = most.checked_div(SMALL).unwrap_or_default();
            let first = if self.small.size > small {
                self.small.first()
            } else {
                self.main.first()
            };
            let first = first.or_else(|| self.small.first());
            let Some(address) = first else {
                return;
            };
            self.pass(address);
        }
    }

    /// Has the slot at `address`, the first of its queue, go on in the main
    /// one if it was used, or else out.
    fn pass(&mut self, address: Arc<Address>) {
        let Some(place) = self.take(&address) else {
            return;
        };
        let uses = match (place.stage, place.uses.checked_sub(1)) {
            (Stage::Main, Some(uses)) => uses,
            (Stage::Small, Some(_)) => 0,
            (Stage::Main, None) => return,
            (Stage::Small, None) => {
                self.left.note(&address, self.main.addresses.len());
                return;
            }
        };
        let stage = Stage::Main;
        self.enter(
            address,
            Place {
                stage,
                uses,
                ..place
            },
        );
    }
}

impl Queue {
    fn first(&self) -> Option<Arc<Address>> {
        self.addresses.values().next().cloned()
    }

    fn enter(&mut self, number: u64, address: Arc<Address>, size: usize) {
        self.size = self.size.saturating_add(size);
        let _none = self.addresses.insert(number, address);
    }

    fn leave(&mut self, number: u64, size: usize) {
        self.size = self.size.saturating_sub(size);
        let _address = self.addresses.remove(&number);
    }

    /// One of them takes `size` bytes, and not `before` as it did.
    const fn weigh(&mut self, before: usize, size: usize) {
        self.size = self.size.saturating_sub(before).saturating_add(size);
    }
}

impl Left {
    /// Notes that `address` left, and forgets all but the last `most`, and
    /// this one.
    fn note(&mut self, address: &Arc<Address>, most: usize) {
        let _before = self.recalls(address);
        let hash = self.hasher.hash_one(address);
        self.notes = self.notes.saturating_add(1);
        let _first = self.order.insert(self.notes, hash);
        let _number = self.numbers.insert(hash, self.notes);
        while self.order.len() > most.max(1) {
            if let Some((_, oldest)) = self.order.pop_first() {
                let _forgotten = self.numbers.remove(&oldest);
            }
        }
    }

    /// Whether `address` left lately. It is then forgotten: it is back.
    fn recalls(&mut self, address: &Arc<Address>) -> bool {
        let hash = self.hasher.hash_one(address);
        let number = self.numbers.remove(&hash);
        number.is_some_and(|number| self.order.remove(&number).is_some())
    }
}
