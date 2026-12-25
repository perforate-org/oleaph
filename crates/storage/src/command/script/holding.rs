//! What a script runs on: the values its keys hold before it, and what
//! it wrote so far, which its later operations see.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Bound;

use oleaph_codec::Order;

use super::Left;
use crate::command::txn::{KeyRange, WriteBatch};
use crate::lifetime::Lifetime;
use crate::span::Window;

/// Why a script could not read a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unread {
    /// The key is not of a name the script declares.
    #[error("the script touched a key it does not declare")]
    Undeclared,
    /// The shard could not read it: the call fails as a whole.
    #[error("the shard could not read the key")]
    Failed,
    /// It reached for a graph it may not, or that is not held where it runs.
    #[error("the call may not reach the graph")]
    Ungraphed,
}

/// Keys with their values, in key order.
pub(crate) type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// A value a key holds, with its lifetime.
pub(crate) type Held = (Vec<u8>, Lifetime);

/// The keys a [`Script`](super::Script) runs on, as they are before it:
/// each value with its lifetime, whether or not it is still alive.
pub trait Holding {
    /// Why a read failed.
    type Error;

    /// The value `key` holds.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn held(&mut self, key: &[u8]) -> Result<Option<Held>, Self::Error>;

    /// What each of `keys` holds, in their order: keys that a namespace
    /// keeps beside its graph, which no call declares. Whoever reads them
    /// from other shards reads all of them at once.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Held>>, Self::Error> {
        keys.iter().map(|key| self.held(key)).collect()
    }

    /// The entries that each of `windows` asks for, in its order: keys as
    /// those of [`Holding::beside`], and read at once as they are. `None` when
    /// they are more than `most` between them.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn windows(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Entries>>, Self::Error> {
        let mut left = most;
        let mut found = Vec::with_capacity(windows.len());
        for window in windows {
            let span = window.span();
            let (start, end) = (Bound::Included(span.start()), span.end().bound());
            let room = u64::try_from(left).unwrap_or(u64::MAX).saturating_add(1);
            let take = window.limit().most().min(room);
            let skip = match window.order() {
                Order::Ascending => 0,
                Order::Descending => self.count_between(start, end)?.saturating_sub(take),
            };
            let mut keys = self.some_between(start, end, skip, take)?;
            if window.order() == Order::Descending {
                keys.reverse();
            }
            let mut entries = Entries::with_capacity(keys.len());
            for key in keys {
                let held = self.held(&key)?;
                entries.extend(held.map(|(value, _lasting)| (key, value)));
            }
            entries.truncate(window.full(&entries).unwrap_or(entries.len()));
            let Some(rest) = left.checked_sub(entries.len()) else {
                return Ok(None);
            };
            left = rest;
            found.push(entries);
        }
        Ok(Some(found))
    }

    /// The keys between `start` and `end` that hold a value, in order.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Self::Error>;

    /// The key at `index`, from zero, among those [`Holding::keys_between`]
    /// finds between `start` and `end`.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Self::Error> {
        let skip = usize::try_from(index).unwrap_or(usize::MAX);
        Ok(self.keys_between(start, end)?.into_iter().nth(skip))
    }

    /// How many keys [`Holding::keys_between`] finds between `start` and
    /// `end`.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn count_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<u64, Self::Error> {
        let count = self.keys_between(start, end)?.len();
        Ok(u64::try_from(count).unwrap_or(u64::MAX))
    }

    /// The `take` keys after the first `skip` of those that
    /// [`Holding::keys_between`] finds between `start` and `end`.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Self::Error> {
        let keys = self.keys_between(start, end)?;
        Ok(some(keys, skip, take))
    }
}

/// The `take` of `keys` after the first `skip`.
fn some(keys: impl IntoIterator<Item = Vec<u8>>, skip: u64, take: u64) -> Vec<Vec<u8>> {
    let skip = usize::try_from(skip).unwrap_or(usize::MAX);
    let take = usize::try_from(take).unwrap_or(usize::MAX);
    keys.into_iter().skip(skip).take(take).collect()
}

/// Keys in a map, as tests and models hold them.
impl Holding for BTreeMap<Vec<u8>, Held> {
    type Error = Infallible;

    fn held(&mut self, key: &[u8]) -> Result<Option<Held>, Infallible> {
        Ok(self.get(key).cloned())
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Infallible> {
        let range = KeyRange::new(start, end);
        Ok(self
            .keys()
            .filter(|key| range.contains(key))
            .cloned()
            .collect())
    }
}

/// The keys a script runs on, with what it wrote so far over them.
pub(super) struct Overlay<'held, H: ?Sized> {
    holding: &'held mut H,
    /// What each key the script wrote holds now: a value, or nothing.
    written: BTreeMap<Vec<u8>, Option<Held>>,
    /// While writes may yet be undone, what each key written since held
    /// in `written` before, oldest first.
    undo: Option<Vec<Undo>>,
}

/// A key a script wrote, and what `written` held for it before: nothing
/// when the script had not written it.
type Undo = (Vec<u8>, Option<Option<Held>>);

impl<'held, H: Holding + ?Sized> Overlay<'held, H> {
    pub(super) const fn new(holding: &'held mut H) -> Self {
        Self {
            holding,
            written: BTreeMap::new(),
            undo: None,
        }
    }

    /// What `key` holds now.
    pub(super) fn held(&mut self, key: &[u8]) -> Result<Option<Held>, H::Error> {
        match self.written.get(key) {
            Some(written) => Ok(written.clone()),
            None => self.holding.held(key),
        }
    }

    /// What each of `keys`, which lie beside the graph, holds.
    pub(super) fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Held>>, H::Error> {
        self.holding.beside(keys)
    }

    /// The entries that each of `windows`, which lie beside the graph, asks
    /// for, if they are not more than `most`.
    pub(super) fn windows(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Entries>>, H::Error> {
        self.holding.windows(windows, most)
    }

    /// Leaves `key` as `left` says.
    pub(super) fn leave(&mut self, key: &[u8], left: Left) {
        let now = match left {
            Left::Untouched => return,
            Left::Set(value, lifetime) => Some((value, lifetime)),
            Left::Removed => None,
        };
        self.write(key.to_vec(), now);
    }

    /// Leaves `key` holding `now`, as a write that may be undone.
    fn write(&mut self, key: Vec<u8>, now: Option<Held>) {
        match &mut self.undo {
            Some(undo) => {
                let before = self.written.insert(key.clone(), now);
                undo.push((key, before));
            }
            None => {
                let _before = self.written.insert(key, now);
            }
        }
    }

    /// Starts writes that [`Overlay::undo`] may undo, until
    /// [`Overlay::keep`].
    pub(super) fn save(&mut self) {
        self.undo = Some(Vec::new());
    }

    /// Whether the script wrote any key.
    pub(super) fn has_written(&self) -> bool {
        !self.written.is_empty()
    }

    /// Keeps the writes since [`Overlay::save`].
    pub(super) fn keep(&mut self) {
        self.undo = None;
    }

    /// Undoes every write, as if none had run.
    pub(super) fn forget(&mut self) {
        self.written.clear();
        self.undo = None;
    }

    /// Undoes the writes since [`Overlay::save`].
    pub(super) fn undo(&mut self) {
        for (key, before) in self.undo.take().into_iter().flatten().rev() {
            let _undone = match before {
                Some(before) => self.written.insert(key, before),
                None => self.written.remove(&key),
            };
        }
    }

    /// How many keys in `range` hold a value now: counted down the keys
    /// as they were unless the script wrote one in `range`.
    pub(super) fn count(&mut self, range: &KeyRange) -> Result<u64, H::Error> {
        if self.written.keys().any(|key| range.contains(key)) {
            let count = self.keys_between(range)?.len();
            return Ok(u64::try_from(count).unwrap_or(u64::MAX));
        }
        self.holding.count_between(range.start(), range.end())
    }

    /// The keys in `range` that hold a value now, in order.
    pub(super) fn keys_between(&mut self, range: &KeyRange) -> Result<Vec<Vec<u8>>, H::Error> {
        let mut keys: std::collections::BTreeSet<Vec<u8>> = self
            .holding
            .keys_between(range.start(), range.end())?
            .into_iter()
            .collect();
        for (key, left) in self.written.iter().filter(|(key, _)| range.contains(key)) {
            if left.is_some() {
                let _new = keys.insert(key.clone());
            } else {
                let _was = keys.remove(key);
            }
        }
        Ok(keys.into_iter().collect())
    }

    /// The `take` keys after the first `skip` in `range` that hold a value
    /// now, in order: found down the keys as they were unless the script
    /// wrote one in `range`.
    pub(super) fn some(
        &mut self,
        range: &KeyRange,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        if self.written.keys().any(|key| range.contains(key)) {
            return Ok(some(self.keys_between(range)?, skip, take));
        }
        self.holding
            .some_between(range.start(), range.end(), skip, take)
    }

    /// The keys in `range` that hold a value now at each of `indices`,
    /// counted from zero in key order: found down the keys as they were
    /// unless the script wrote one in `range`.
    pub(super) fn nths(
        &mut self,
        range: &KeyRange,
        indices: impl IntoIterator<Item = u64>,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        if self.written.keys().any(|key| range.contains(key)) {
            let keys = self.keys_between(range)?;
            return Ok(indices
                .into_iter()
                .filter_map(|index| {
                    let index = usize::try_from(index).ok()?;
                    keys.get(index).cloned()
                })
                .collect());
        }
        let mut found = Vec::new();
        for index in indices {
            found.extend(
                self.holding
                    .nth_between(range.start(), range.end(), index)?,
            );
        }
        Ok(found)
    }

    /// The first key in `range` that holds a value now: found down the
    /// keys as they were, past those the script removed, and among those
    /// it wrote.
    pub(super) fn first(&mut self, range: &KeyRange) -> Result<Option<Vec<u8>>, H::Error> {
        let held = self.held_first(range)?;
        let written = self.written_in(range).next().cloned();
        Ok(match (held, written) {
            (Some(held), Some(written)) => Some(held.min(written)),
            (held, written) => held.or(written),
        })
    }

    /// The last key in `range` that holds a value now, as
    /// [`Overlay::first`] finds the first.
    pub(super) fn last(&mut self, range: &KeyRange) -> Result<Option<Vec<u8>>, H::Error> {
        let held = self.held_last(range)?;
        let written = self.written_in(range).next_back().cloned();
        Ok(match (held, written) {
            (Some(held), Some(written)) => Some(held.max(written)),
            (held, written) => held.or(written),
        })
    }

    /// The keys in `range` the script wrote a value to, in order.
    fn written_in<'range>(
        &'range self,
        range: &'range KeyRange,
    ) -> impl DoubleEndedIterator<Item = &'range Vec<u8>> + 'range {
        self.written
            .iter()
            .filter(|(key, left)| left.is_some() && range.contains(key))
            .map(|(key, _)| key)
    }

    /// The first key in `range` as they were that the script did not
    /// remove.
    fn held_first(&mut self, range: &KeyRange) -> Result<Option<Vec<u8>>, H::Error> {
        let mut index = 0_u64;
        loop {
            let key = self
                .holding
                .nth_between(range.start(), range.end(), index)?;
            match key {
                Some(key) if self.removed(&key) => index = index.saturating_add(1),
                other => return Ok(other),
            }
        }
    }

    /// The last key in `range` as they were that the script did not
    /// remove.
    fn held_last(&mut self, range: &KeyRange) -> Result<Option<Vec<u8>>, H::Error> {
        let mut left = self.holding.count_between(range.start(), range.end())?;
        while let Some(index) = left.checked_sub(1) {
            let key = self
                .holding
                .nth_between(range.start(), range.end(), index)?;
            match key {
                Some(key) if self.removed(&key) => left = index,
                other => return Ok(other),
            }
        }
        Ok(None)
    }

    /// Whether the script removed `key`.
    fn removed(&self, key: &[u8]) -> bool {
        matches!(self.written.get(key), Some(None))
    }

    /// Removes every key in `range` that holds a value now.
    pub(super) fn clear(&mut self, range: &KeyRange) -> Result<(), H::Error> {
        let mut gone = self.holding.keys_between(range.start(), range.end())?;
        gone.extend(
            self.written
                .iter()
                .filter(|(key, left)| left.is_some() && range.contains(key))
                .map(|(key, _)| key.clone()),
        );
        for key in gone {
            self.write(key, None);
        }
        Ok(())
    }

    /// The writes the script made, in key order.
    pub(super) fn into_batch(self) -> WriteBatch {
        self.written
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, left)| match left {
                Some((value, lifetime)) => batch.put_for(key, value, lifetime),
                None => batch.delete(key),
            })
    }
}
