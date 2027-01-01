//! Pages of bytes, each under a key of its own, remembered for the rest of
//! the call.
//!
//! What a page ends in zeros is not kept, nor a page of zeros alone: a page
//! takes as much as is written in it.
//!
//! A call that walks a tree reads the same few pages again and again. Each
//! time but the first it finds them here, and asks the database for none. An
//! instance of a component serves one call, so what it remembers ends with
//! that; `testing` forgets it itself.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;

use oleaph_data::Map;

use crate::area::place::{Answered, Place};
use crate::error::{Error, Refusal};

/// Which layout the pages, and what is kept beside them, are in. It is raised
/// when one of them changes, and what is then still in an older one is read as
/// that says.
///
/// It is the first byte of what is kept beside the pages. The key already says
/// what they are of, so there is no other mark.
const LAYOUT: u8 = 1;

/// The most pages remembered at once: 4 MiB of them.
const MOST: usize = 1024;

/// What is kept beside the pages of a volume, or one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    /// Which pages there are, under the bare prefix.
    Extent,
    Page(u32),
}

/// What was read or written.
#[derive(Debug)]
struct Read {
    /// What each slot holds, up to the zeros it ends in, by the prefix of
    /// its key.
    slots: BTreeMap<Vec<u8>, BTreeMap<Slot, Vec<u8>>>,
    count: usize,
}

impl Read {
    const fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            count: 0,
        }
    }

    /// What `slot` under `prefix` holds, if that is known.
    fn held(&self, prefix: &[u8], slot: Slot) -> Option<&[u8]> {
        Some(self.slots.get(prefix)?.get(&slot)?)
    }

    /// Remembers that `slot` under `prefix` holds `held`.
    fn hold(&mut self, prefix: &[u8], slot: Slot, held: Vec<u8>) {
        if self.count >= MOST {
            *self = Self::new();
        }
        if !self.slots.contains_key(prefix) {
            drop(self.slots.insert(prefix.to_vec(), BTreeMap::new()));
        }
        let before = self.slots.get_mut(prefix);
        if before.and_then(|slots| slots.insert(slot, held)).is_none() {
            self.count = self.count.saturating_add(1);
        }
    }

    /// Forgets `pages` under `prefix`.
    fn forget(&mut self, prefix: &[u8], pages: &Range<u32>) {
        if let Some(slots) = self.slots.get_mut(prefix) {
            let before = slots.len();
            slots.retain(|slot, _| !matches!(slot, Slot::Page(page) if pages.contains(page)));
            let gone = before.saturating_sub(slots.len());
            self.count = self.count.saturating_sub(gone);
        }
    }
}

thread_local! {
    static READ: RefCell<Read> = const { RefCell::new(Read::new()) };
}

/// The pages under a prefix.
#[derive(Debug, Clone)]
pub(crate) struct Pages(Map<u32, Vec<u8>>);

impl Pages {
    /// How many bytes a page is.
    pub(crate) const SIZE: usize = 4096;

    /// The pages that are values of `map`.
    pub(crate) const fn of(map: Map<u32, Vec<u8>>) -> Self {
        Self(map)
    }

    /// The bytes that each of their keys begins with.
    pub(crate) fn prefix(&self) -> &[u8] {
        self.0.prefix()
    }

    /// What `slot` holds, up to the zeros it ends in.
    pub(crate) fn get(&self, slot: Slot) -> Answered<Vec<u8>> {
        self.seen(slot, <[u8]>::to_vec)
    }

    /// What is kept beside the pages, up to `N` bytes and with zeros after it:
    /// zeros alone when nothing is.
    pub(crate) fn beside<const N: usize>(&self) -> Result<[u8; N], Error> {
        let seen = self.seen(Slot::Extent, |held| match held.split_first() {
            None => Ok([0; N]),
            Some((&LAYOUT, held)) => {
                let mut held = held.iter().copied();
                Ok(std::array::from_fn(|_| held.next().unwrap_or(0)))
            }
            Some((layout, _)) => Err(Error::UnknownLayout(*layout)),
        });
        seen.map_err(Refusal::from)?
    }

    /// Has `held` be kept beside the pages: nothing, when it is zeros alone.
    pub(crate) fn put_beside(&self, held: &[u8]) -> Result<(), Error> {
        let held = if held.iter().all(|byte| *byte == 0) {
            Vec::new()
        } else {
            [&[LAYOUT], held].concat()
        };
        Ok(self
            .put(vec![(Slot::Extent, held)], None)
            .map_err(Refusal::from)?)
    }

    /// Reads the bytes from `start` on of what `slot` holds into `into`.
    pub(crate) fn read(&self, slot: Slot, start: usize, into: &mut [u8]) -> Answered<()> {
        self.seen(slot, |held| {
            let held = held.get(start..).unwrap_or_default();
            let (held, _) = held.split_at_checked(into.len()).unwrap_or((held, &[]));
            let (there, zeros) = into.split_at_mut_checked(held.len()).unwrap_or_default();
            there.copy_from_slice(held);
            zeros.fill(0);
        })
    }

    /// The first of `pages` that holds anything.
    pub(crate) fn first(&self, pages: &Range<u32>) -> Result<Option<u32>, Error> {
        let Some(range) = self.0.range(pages) else {
            return Ok(None);
        };
        let first = Place::Own.entries(range.start(), range.end(), 1);
        let first = first.map_err(Refusal::from)?.pop();
        Ok(first.map(|(key, _)| self.0.read_key(&key)).transpose()?)
    }

    /// Has each slot hold what is beside it, for as long as `lives` says or
    /// until it is put again.
    pub(crate) fn put(
        &self,
        mut slots: Vec<(Slot, Vec<u8>)>,
        lives: Option<Duration>,
    ) -> Answered<()> {
        for (_, held) in &mut slots {
            let last = held.iter().rposition(|byte| *byte != 0);
            held.truncate(last.map_or(0, |last| last.saturating_add(1)));
        }
        let (kept, zeros): (Vec<_>, Vec<_>) =
            slots.into_iter().partition(|(_, held)| !held.is_empty());
        if !kept.is_empty() {
            let entries = kept
                .iter()
                .map(|(slot, held)| (self.key(*slot), held.as_slice()));
            Place::Own.put_all(entries, lives)?;
        }
        for (slot, _) in &zeros {
            let _held = Place::Own.take(&self.key(*slot))?;
        }
        READ.with_borrow_mut(|read| {
            for (slot, held) in kept.into_iter().chain(zeros) {
                read.hold(self.prefix(), slot, held);
            }
        });
        Ok(())
    }

    /// Drops `pages`.
    pub(crate) fn drop_all(&self, pages: &Range<u32>) -> Answered<()> {
        let Some(range) = self.0.range(pages) else {
            return Ok(());
        };
        let _dropped = Place::Own.remove_entries(&range, u32::MAX)?;
        READ.with_borrow_mut(|read| {
            read.forget(self.prefix(), pages);
        });
        Ok(())
    }

    /// What `see` makes of what `slot` holds.
    fn seen<T>(&self, slot: Slot, see: impl FnOnce(&[u8]) -> T) -> Answered<T> {
        READ.with_borrow_mut(|read| {
            if let Some(held) = read.held(self.prefix(), slot) {
                return Ok(see(held));
            }
            let held = Place::Own.get(&self.key(slot))?.unwrap_or_default();
            let seen = see(&held);
            read.hold(self.prefix(), slot, held);
            Ok(seen)
        })
    }

    /// The key of `slot`.
    fn key(&self, slot: Slot) -> Vec<u8> {
        match slot {
            Slot::Extent => self.prefix().to_vec(),
            Slot::Page(page) => self.0.key(&page),
        }
    }
}

/// What `run` answers as an instance of its own, which knows no page at first
/// and whose pages no other knows.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn apart<T>(run: impl FnOnce() -> T) -> T {
    let before = READ.replace(Read::new());
    let ran = run();
    drop(READ.replace(before));
    ran
}

#[cfg(test)]
mod tests;
