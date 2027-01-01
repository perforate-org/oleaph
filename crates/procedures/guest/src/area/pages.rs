//! Pages of bytes, each under a key of its own, remembered for the rest of
//! the call.
//!
//! A page says which [`Format`] it is in, as a value of a map does
//! ([`oleaph_data::marked`]), and so does what is kept beside them: an app
//! changes what its pages hold as it changes its values, one key after
//! another.
//!
//! What a page ends in zeros is not kept, nor a page of zeros alone: a page
//! takes as much as is written in it.
//!
//! A call that walks a tree reads the same few pages again and again. Each
//! time but the first it finds them here, and asks the database for none. An
//! instance of a component serves one call, so what it remembers ends with
//! that; `testing` forgets it itself.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::time::Duration;

use oleaph_data::{Format, Malformed, Map, mark_of, unmarked};

use crate::area::place::{Answered, Place};
use crate::error::{Error, Refusal};

/// Which layout the pages, and what is kept beside them, are in. It is raised
/// when one of them changes, and what is then still in an older one is read as
/// that says.
///
/// It is the first byte of what is kept beside the pages.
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

impl Slot {
    /// Whether it is one of `pages`.
    fn is_in(self, pages: &Range<u32>) -> bool {
        matches!(self, Self::Page(page) if pages.contains(&page))
    }
}

/// What a slot holds, up to the zeros it ends in, and the format of that: no
/// bytes, of the first format, where there is nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    format: Format,
    bytes: Vec<u8>,
}

impl Held {
    /// `bytes`, which are in `format`.
    pub(crate) fn new(format: Format, mut bytes: Vec<u8>) -> Self {
        let last = bytes.iter().rposition(|byte| *byte != 0);
        bytes.truncate(last.map_or(0, |last| last.saturating_add(1)));
        let format = if bytes.is_empty() {
            Format::FIRST
        } else {
            format
        };
        Self { format, bytes }
    }

    /// What is kept as `kept`.
    fn of(kept: Option<Vec<u8>>) -> Result<Self, Malformed> {
        let kept = kept.unwrap_or_default();
        let (format, bytes) = unmarked(&kept)?;
        if bytes.len() == kept.len() {
            return Ok(Self {
                format,
                bytes: kept,
            });
        }
        let bytes = bytes.to_vec();
        Ok(Self { format, bytes })
    }

    /// Nothing is there, or zeros alone.
    pub(crate) const fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub(crate) const fn format(&self) -> Format {
        self.format
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// What was read or written.
#[derive(Debug)]
struct Read {
    /// What each slot holds, by the prefix of its key.
    slots: BTreeMap<Vec<u8>, BTreeMap<Slot, Held>>,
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
    fn held(&self, prefix: &[u8], slot: Slot) -> Option<&Held> {
        self.slots.get(prefix)?.get(&slot)
    }

    /// Remembers that `slot` under `prefix` holds `held`.
    fn hold(&mut self, prefix: &[u8], slot: Slot, held: Held) {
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
            slots.retain(|slot, _| !slot.is_in(pages));
            let gone = before.saturating_sub(slots.len());
            self.count = self.count.saturating_sub(gone);
        }
    }
}

/// How far what is done with a [copy](Pages::copy) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// It is being changed.
    Changing,
    /// It is as it is to be, and may be written.
    Changed,
}

/// Pages that are being changed, or were and are not written yet.
#[derive(Debug)]
struct Copied {
    stage: Stage,
    /// The slots that hold something in the database.
    before: BTreeSet<Slot>,
    now: BTreeMap<Slot, Held>,
}

thread_local! {
    static READ: RefCell<Read> = const { RefCell::new(Read::new()) };
    /// The copies that stand for what the database holds, by prefix.
    static COPIED: RefCell<BTreeMap<Vec<u8>, Copied>> = const { RefCell::new(BTreeMap::new()) };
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

    /// Has all that is read and written of these be of a copy of them, until
    /// that is [written](Self::write_copy).
    pub(crate) fn copy(&self) -> Result<(), Error> {
        let keys = self.0.range(&..).ok_or(Malformed::Outside)?;
        let entries = Place::Own.entries(keys.start(), keys.end(), u32::MAX);
        let mut now = BTreeMap::new();
        for (key, kept) in entries.map_err(Refusal::from)? {
            let slot = if key == self.prefix() {
                Slot::Extent
            } else {
                Slot::Page(self.0.read_key(&key)?)
            };
            let _none = now.insert(slot, Held::of(Some(kept))?);
        }
        let before = now.keys().copied().collect();
        let stage = Stage::Changing;
        let copied = Copied { stage, before, now };
        let _before = COPIED.with_borrow_mut(|all| all.insert(self.prefix().to_vec(), copied));
        Ok(())
    }

    /// How far the [copy](Self::copy) is that stands for them, if one does.
    pub(crate) fn copied(&self) -> Option<Stage> {
        COPIED.with_borrow(|all| Some(all.get(self.prefix())?.stage))
    }

    /// Says that the copy is as it is to be, or has it go if `changed` says that
    /// it is not.
    pub(crate) fn end_copy(&self, changed: Result<(), Error>) -> Result<(), Error> {
        COPIED.with_borrow_mut(|all| {
            if changed.is_err() {
                let _gone = all.remove(self.prefix());
            } else if let Some(copied) = all.get_mut(self.prefix()) {
                copied.stage = Stage::Changed;
            }
        });
        changed
    }

    /// Has the database hold what the copy does, all of it in `format`.
    pub(crate) fn write_copy(&self, format: Format) -> Result<(), Error> {
        let copied = COPIED.with_borrow_mut(|all| all.remove(self.prefix()));
        let Some(Copied { before, now, .. }) = copied else {
            return Ok(());
        };
        let gone = before.into_iter().filter(|slot| !now.contains_key(slot));
        let gone: Vec<_> = gone
            .map(|slot| (slot, Held::new(format, Vec::new())))
            .collect();
        let now = now.into_iter();
        let now = now.map(|(slot, held)| (slot, Held::new(format, held.bytes)));
        self.put(now.chain(gone).collect(), None)
    }

    /// What `slot` holds.
    pub(crate) fn get(&self, slot: Slot) -> Result<Held, Error> {
        self.seen(slot, Held::clone)
    }

    /// What is kept beside the pages, up to `N` bytes and with zeros after it:
    /// zeros alone when nothing is.
    pub(crate) fn beside<const N: usize>(&self) -> Result<[u8; N], Error> {
        self.seen(Slot::Extent, |held| match held.bytes.split_first() {
            None => Ok([0; N]),
            Some((&LAYOUT, held)) => {
                let mut held = held.iter().copied();
                Ok(std::array::from_fn(|_| held.next().unwrap_or(0)))
            }
            Some((layout, _)) => Err(Error::UnknownLayout(*layout)),
        })?
    }

    /// Has `held` be kept beside the pages, in `format`: nothing, when it is
    /// zeros alone.
    pub(crate) fn put_beside(&self, format: Format, held: &[u8]) -> Result<(), Error> {
        let held = if held.iter().all(|byte| *byte == 0) {
            Vec::new()
        } else {
            [&[LAYOUT], held].concat()
        };
        self.put(vec![(Slot::Extent, Held::new(format, held))], None)
    }

    /// Reads the bytes from `start` on of what `slot` holds into `into`.
    pub(crate) fn read(&self, slot: Slot, start: usize, into: &mut [u8]) -> Result<(), Error> {
        self.seen(slot, |held| {
            let held = held.bytes.get(start..).unwrap_or_default();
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
        slots: Vec<(Slot, Held)>,
        lives: Option<Duration>,
    ) -> Result<(), Error> {
        let slots = COPIED.with_borrow_mut(|all| match all.get_mut(self.prefix()) {
            None => Some(slots),
            Some(copied) => {
                copied.now.extend(slots);
                None
            }
        });
        let Some(slots) = slots else {
            return Ok(());
        };
        let (kept, zeros): (Vec<_>, Vec<_>) =
            slots.into_iter().partition(|(_, held)| !held.is_empty());
        if !kept.is_empty() {
            let laid: Vec<_> = kept.iter().map(|(_, held)| laid(held)).collect();
            let keys = kept.iter().map(|(slot, _)| self.key(*slot));
            let entries = keys.zip(laid.iter().map(AsRef::as_ref));
            Place::Own.put_all(entries, lives).map_err(Refusal::from)?;
        }
        for (slot, _) in &zeros {
            let _held = Place::Own.take(&self.key(*slot)).map_err(Refusal::from)?;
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
        let is_copied = COPIED.with_borrow_mut(|all| {
            let copied = all.get_mut(self.prefix());
            let now = copied.map(|copied| &mut copied.now);
            now.map(|now| now.retain(|slot, _| !slot.is_in(pages)))
        });
        if is_copied.is_some() {
            return Ok(());
        }
        let _dropped = Place::Own.remove_entries(&range, u32::MAX)?;
        READ.with_borrow_mut(|read| {
            read.forget(self.prefix(), pages);
        });
        Ok(())
    }

    /// What `see` makes of what `slot` holds.
    fn seen<T>(&self, slot: Slot, see: impl FnOnce(&Held) -> T) -> Result<T, Error> {
        if self.copied().is_some() {
            let nothing = Held::new(Format::FIRST, Vec::new());
            return Ok(COPIED.with_borrow(|all| {
                let copied = all.get(self.prefix());
                see(copied
                    .and_then(|copied| copied.now.get(&slot))
                    .unwrap_or(&nothing))
            }));
        }
        READ.with_borrow_mut(|read| {
            if let Some(held) = read.held(self.prefix(), slot) {
                return Ok(see(held));
            }
            let held = Place::Own.get(&self.key(slot)).map_err(Refusal::from)?;
            let held = Held::of(held)?;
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

/// `held` as it is kept: most is its bytes alone.
fn laid(held: &Held) -> Cow<'_, [u8]> {
    let mut laid = mark_of(held.format, &held.bytes);
    if laid.is_empty() {
        return Cow::Borrowed(&held.bytes);
    }
    laid.extend_from_slice(&held.bytes);
    Cow::Owned(laid)
}

/// What `run` answers as an instance of its own, which knows no page at first
/// and whose pages no other knows.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn apart<T>(run: impl FnOnce() -> T) -> T {
    let before = (READ.replace(Read::new()), COPIED.take());
    let ran = run();
    drop((READ.replace(before.0), COPIED.replace(before.1)));
    ran
}

#[cfg(test)]
mod tests;
