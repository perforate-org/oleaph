//! Where a state keeps its keys and their versions: in memory, or in pages
//! on disk.

use std::borrow::Cow;
use std::convert::Infallible;
use std::ops::Bound;

use oleaph_graph::Partitions;
use oleaph_tree::{Checkpointed as CheckpointedTree, TreeError};

pub(in crate::state) use self::checkpoints::split;
pub use self::checkpoints::{Checkpoints, Freezing, Merged, Merging, Written};
use self::cow::{CowMap, Keep, Weigh, Weight};
pub(super) use self::due::{Due, Forgetting, Reached};
use super::{Footprint, Version, Versions};

mod checkpoints;
mod cow;
mod due;

/// A key and its versions, as a [`Medium`] reads them.
pub type Record<'a> = (Cow<'a, [u8]>, Cow<'a, Versions>);

/// Where a medium keeps its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Keeping {
    /// In memory alone: a snapshot encodes them all.
    InMemory,
    /// In pages on disk, some perhaps in memory too: a snapshot is a
    /// checkpoint of the pages.
    InPages,
}

/// Keys, each with the versions of its value, to read: what a [`Medium`]
/// keeps, or what a checkpoint of one held.
pub trait Keys: Sync {
    /// Why it could not read or keep a key.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Its keys between two bounds, in key order.
    type Range<'a>: Iterator<Item = Result<Record<'a>, Self::Error>>
    where
        Self: 'a;

    /// The versions of `key`, if it keeps any. None of them is newer than
    /// `newest`, the state's version.
    ///
    /// # Errors
    ///
    /// When it cannot read them.
    fn versions(
        &self,
        key: &[u8],
        newest: Version,
    ) -> Result<Option<Cow<'_, Versions>>, Self::Error>;

    /// Its keys between `start` and `end`, none of their versions newer
    /// than `newest`. An empty or reversed range yields nothing.
    fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Self::Range<'a>;

    /// How many keys it keeps.
    fn count(&self) -> u64;

    /// How many of its keys between `start` and `end` hold a value at
    /// `newest`, whether that value's lifetime is over or not. It walks
    /// them unless the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        newest: Version,
    ) -> Result<u64, Self::Error> {
        let mut count = 0_u64;
        for record in self.range(start, end, newest) {
            let (_, versions) = record?;
            if holds(&versions, newest) {
                count = count.saturating_add(1);
            }
        }
        Ok(count)
    }

    /// The key at `index`, counted from zero, among its keys from `start`
    /// on that hold a value at `newest`, as [`Keys::holding`] counts
    /// them. It walks them unless the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Self::Error> {
        let mut left = index;
        for record in self.range(start, Bound::Unbounded, newest) {
            let (key, versions) = record?;
            if !holds(&versions, newest) {
                continue;
            }
            match left.checked_sub(1) {
                Some(fewer) => left = fewer,
                None => return Ok(Some(key)),
            }
        }
        Ok(None)
    }

    /// Where it keeps its keys.
    fn keeping(&self) -> Keeping {
        Keeping::InMemory
    }

    /// The bytes its keys take with their versions, none newer than
    /// `newest`, as [`Footprint`] counts them. It walks every key unless
    /// the medium keeps a tally.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn footprint(&self, newest: Version) -> Result<Footprint, Self::Error> {
        let mut footprint = Footprint::ZERO;
        for record in self.range(Bound::Unbounded, Bound::Unbounded, newest) {
            let (key, versions) = record?;
            footprint = footprint.saturating_add(Footprint::of(&key, &versions));
        }
        Ok(footprint)
    }

    /// The key to split it at so that its footprint, none of its versions
    /// newer than `newest`, is cut in two halves as nearly even as whole
    /// keys allow: as [`KvStateOn::middle`](super::KvStateOn::middle) says.
    /// It walks every key unless the medium keeps a tally of its parts.
    ///
    /// # Errors
    ///
    /// When it cannot read a key.
    fn middle(&self, newest: Version) -> Result<Option<Cow<'_, [u8]>>, Self::Error> {
        middle_of_all(self, newest)
    }
}

/// The middle of `keys`, as [`Keys::middle`] says, found by walking them
/// all.
///
/// # Errors
///
/// When a key cannot be read.
pub(super) fn middle_of_all<K: Keys + ?Sized>(
    keys: &K,
    newest: Version,
) -> Result<Option<Cow<'_, [u8]>>, K::Error> {
    // Half rounded up, so an even cut is taken at once.
    let half = keys.footprint(newest)?.bytes().div_ceil(2);
    let mut keys = keys.range(Bound::Unbounded, Bound::Unbounded, newest);
    let Some(first) = keys.next() else {
        return Ok(None);
    };
    let (first, kept) = first?;
    let mut before = Footprint::of(&first, &kept).bytes();
    let mut last = None;
    for record in keys {
        let (key, history) = record?;
        if before >= half {
            return Ok(Some(key));
        }
        before = before.saturating_add(Footprint::of(&key, &history).bytes());
        last = Some(key);
    }
    Ok(last)
}

/// Whether `BTreeMap::range` accepts the bounds: it panics when start is
/// after end, or when both exclude the same key.
pub(super) fn is_ordered(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    match (start, end) {
        (Bound::Excluded(start), Bound::Excluded(end)) => start < end,
        (
            Bound::Included(start) | Bound::Excluded(start),
            Bound::Included(end) | Bound::Excluded(end),
        ) => start <= end,
        (Bound::Unbounded, _) | (_, Bound::Unbounded) => true,
    }
}

/// Whether `versions` hold a value at `newest`.
fn holds(versions: &Versions, newest: Version) -> bool {
    versions.at(newest).is_some()
}

/// A key counts as one if its newest version is a value, and takes the
/// bytes of its [`Footprint`].
impl Weigh for Versions {
    fn weight(&self, key: &[u8]) -> Weight {
        Weight::new(
            u64::from(holds(self, self.newest())),
            Footprint::of(key, self).bytes(),
        )
    }
}

/// Where a [`KvStateOn`](super::KvStateOn) keeps its keys, each with the
/// versions of its value it still reads, and changes them.
///
/// The state decides what the versions are; a medium only keeps them, so
/// that states on different media that apply the same commands hold the
/// same keys and read alike. [`Memory`] keeps them in memory and never
/// fails; [`Paged`](super::Paged) keeps them in pages on disk and fails
/// when the disk does.
pub trait Medium: Keys {
    /// Changes the versions of `key` by `change`, starting from none if it
    /// keeps none, and keeps what `change` leaves.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep them; `key` may then hold either its
    /// old versions or the new ones.
    fn write(
        &mut self,
        key: &[u8],
        newest: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), Self::Error>;

    /// Passes every key to `sweep`, which may change its versions, and
    /// keeps what [`Swept`] says.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep a key; the keys before it may be swept
    /// and the rest not.
    fn sweep(
        &mut self,
        newest: Version,
        sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), Self::Error>;

    /// Passes `key` and its versions, if it keeps the key and `due` holds
    /// for them, to `sweep`, which may change them, and keeps what
    /// [`Swept`] says: as [`Medium::sweep`] does for every key. `due`
    /// says whether `sweep` may change them at all: a medium need not ask
    /// it, but one in memory reads with it first, so that a key not due
    /// costs no copy of what a clone shares. Returns what `sweep` told
    /// beside [`Swept`], or `None` when it did not pass the key to it.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep the key.
    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        newest: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, Self::Error>;

    /// Moves every key at or after `at` into `into`, which keeps no keys,
    /// and hands it back.
    ///
    /// # Errors
    ///
    /// When it cannot read or keep a key; the keys may then be in either.
    fn split_off(&mut self, at: &[u8], into: Self, newest: Version) -> Result<Self, Self::Error>
    where
        Self: Sized;

    /// Keeps `keys`, which are none newer than `newest`, in place of its
    /// own: a medium in memory takes them as they are.
    ///
    /// # Errors
    ///
    /// When it cannot keep a key; it may then hold part of either.
    fn refill(&mut self, keys: Memory, newest: Version) -> Result<(), Self::Error> {
        self.sweep(newest, |_, _| Swept::Gone)?;
        for (key, versions) in keys.0.into_entries() {
            self.write(&key, newest, |kept| *kept = versions)?;
        }
        Ok(())
    }

    /// The checkpoints of the store it keeps its keys in, if it keeps them
    /// in one: what a checkpoint holds survives a restart. In memory,
    /// `None`. The store holds every key as it is now first, so that a
    /// checkpoint frozen at once holds them.
    ///
    /// # Errors
    ///
    /// When it cannot keep a key in the store.
    fn checkpoints(&mut self) -> Result<Option<Checkpoints<'_>>, Self::Error> {
        Ok(None)
    }

    /// The owner's bytes of its store's newest checkpoint, if it keeps
    /// its keys in a store that has one.
    fn checkpointed(&self) -> Option<&[u8]> {
        None
    }

    /// The graph kept beside its keys, read from its store as the
    /// checkpoint the store opened at holds it, if it keeps its keys in a
    /// store that keeps one.
    ///
    /// # Errors
    ///
    /// When the graph cannot be read.
    fn read_graph(&mut self) -> Result<Option<Partitions>, Self::Error> {
        Ok(None)
    }

    /// Its keys as its store's newest checkpoint holds them, to read as
    /// they were while it goes on changing: `None` in memory, or before
    /// the first checkpoint.
    ///
    /// # Errors
    ///
    /// When the checkpoint's head cannot be read or does not decode.
    fn checkpointed_keys(&self) -> Result<Option<CheckpointedTree>, TreeError> {
        Ok(None)
    }
}

/// What sweeping did to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Swept {
    /// Nothing.
    Same,
    /// It changed the key's versions.
    Changed,
    /// The key goes.
    Gone,
}

/// Keys kept in memory, in key order.
///
/// A clone shares its keys with it, at the cost of a reference count:
/// each copies only what the other changes after.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory(CowMap<Versions>);

impl Keys for Memory {
    type Error = Infallible;
    type Range<'a> = MemoryRange<'a>;

    fn versions(&self, key: &[u8], _: Version) -> Result<Option<Cow<'_, Versions>>, Infallible> {
        Ok(self.0.get(key).map(Cow::Borrowed))
    }

    fn range<'a>(&'a self, start: Bound<&[u8]>, end: Bound<&[u8]>, _: Version) -> MemoryRange<'a> {
        MemoryRange(
            is_ordered(start, end)
                .then(|| self.0.range(start, end))
                .into_iter()
                .flatten(),
        )
    }

    fn count(&self) -> u64 {
        u64::try_from(self.0.len()).unwrap_or(u64::MAX)
    }

    /// Summed down two paths of its tree: what it holds of a key is no
    /// newer than `newest`, so the newest version is the one to count.
    fn holding(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        _: Version,
    ) -> Result<u64, Infallible> {
        Ok(if is_ordered(start, end) {
            self.0.weigh(start, end)
        } else {
            0
        })
    }

    /// Found down one path of its tree.
    fn nth_holding(
        &self,
        start: Bound<&[u8]>,
        index: u64,
        _: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        Ok(self.0.nth(start, index).map(Cow::Borrowed))
    }

    /// The tally of its tree: what it holds of a key is no newer than
    /// `newest`.
    fn footprint(&self, _: Version) -> Result<Footprint, Infallible> {
        Ok(Footprint::new(self.0.bytes()))
    }

    /// Found down one path of its tree, and one step on.
    fn middle(&self, _: Version) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        if self.0.len() < 2 {
            return Ok(None);
        }
        // The first key with which the keys up to it take half, rounded
        // up, so an even cut is taken at once; the split is after it.
        let half = self.0.bytes().div_ceil(2);
        let Some(reached) = self.0.reaching(half.saturating_sub(1)) else {
            return Ok(None);
        };
        let after = self
            .0
            .range(Bound::Excluded(reached), Bound::Unbounded)
            .next();
        Ok(Some(Cow::Borrowed(after.map_or(reached, |(key, _)| key))))
    }
}

impl Memory {
    /// Takes `key` and its versions out, if it keeps them.
    pub(super) fn take(&mut self, key: &[u8]) -> Option<Versions> {
        self.0.remove(key)
    }

    /// Keeps `versions` as the versions of `key`.
    pub(super) fn keep(&mut self, key: &[u8], versions: Versions) {
        self.0.update(key, |kept| *kept = versions);
    }
}

impl Medium for Memory {
    fn write(
        &mut self,
        key: &[u8],
        _: Version,
        change: impl FnOnce(&mut Versions),
    ) -> Result<(), Infallible> {
        self.0.update(key, change);
        Ok(())
    }

    fn sweep(
        &mut self,
        _: Version,
        mut sweep: impl FnMut(&[u8], &mut Versions) -> Swept,
    ) -> Result<(), Infallible> {
        self.0
            .retain(|key, versions| sweep(key, versions) != Swept::Gone);
        Ok(())
    }

    fn sweep_key<R>(
        &mut self,
        key: &[u8],
        _: Version,
        due: impl Fn(&Versions) -> bool,
        sweep: impl FnOnce(&[u8], &mut Versions) -> (Swept, R),
    ) -> Result<Option<R>, Infallible> {
        // Swept where it lies, in one walk down the map: a copy would cost
        // the versions' and, put back, a second walk.
        let mut told = None;
        self.0.prune(key, due, |versions| {
            let (swept, tells) = sweep(key, versions);
            told = Some(tells);
            match swept {
                Swept::Gone => Keep::Dropped,
                Swept::Same | Swept::Changed => Keep::Kept,
            }
        });
        Ok(told)
    }

    fn split_off(&mut self, at: &[u8], _: Self, _: Version) -> Result<Self, Infallible> {
        Ok(Self(self.0.split_off(at)))
    }

    fn refill(&mut self, keys: Self, _: Version) -> Result<(), Infallible> {
        *self = keys;
        Ok(())
    }
}

/// The keys of [`Memory`] between two bounds.
#[derive(Debug)]
pub struct MemoryRange<'a>(std::iter::Flatten<std::option::IntoIter<cow::Range<'a, Versions>>>);

impl<'a> Iterator for MemoryRange<'a> {
    type Item = Result<Record<'a>, Infallible>;

    fn next(&mut self) -> Option<Self::Item> {
        let (key, versions) = self.0.next()?;
        Some(Ok((Cow::Borrowed(key), Cow::Borrowed(versions))))
    }
}

/// What never fails, as what it holds.
///
/// A state on [`Memory`] reads and applies without fail, but through the
/// same calls as a state on disk, which return a [`Result`]: this takes
/// the value out.
pub trait Sure {
    /// What it holds.
    type Output;

    /// What it holds.
    fn sure(self) -> Self::Output;
}

impl<T> Sure for Result<T, Infallible> {
    type Output = T;

    fn sure(self) -> T {
        match self {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }
}
