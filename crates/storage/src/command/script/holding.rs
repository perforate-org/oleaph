//! What a script runs on: the values its keys hold before it, and what
//! it wrote so far, which its later operations see.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Bound;

use super::Left;
use crate::command::batch::WriteBatch;
use crate::command::txn::KeyRange;
use crate::lifetime::Lifetime;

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
pub(super) struct Overlay<'held, H> {
    holding: &'held mut H,
    /// What each key the script wrote holds now: a value, or nothing.
    written: BTreeMap<Vec<u8>, Option<Held>>,
}

impl<'held, H: Holding> Overlay<'held, H> {
    pub(super) const fn new(holding: &'held mut H) -> Self {
        Self {
            holding,
            written: BTreeMap::new(),
        }
    }

    /// What `key` holds now.
    pub(super) fn held(&mut self, key: &[u8]) -> Result<Option<Held>, H::Error> {
        match self.written.get(key) {
            Some(written) => Ok(written.clone()),
            None => self.holding.held(key),
        }
    }

    /// Leaves `key` as `left` says.
    pub(super) fn leave(&mut self, key: &[u8], left: Left) {
        let now = match left {
            Left::Untouched => return,
            Left::Set(value, lifetime) => Some((value, lifetime)),
            Left::Removed => None,
        };
        let _before = self.written.insert(key.to_vec(), now);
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

    /// Removes every key in `range` that holds a value now.
    pub(super) fn clear(&mut self, range: &KeyRange) -> Result<(), H::Error> {
        let held = self.holding.keys_between(range.start(), range.end())?;
        for (_, left) in self
            .written
            .iter_mut()
            .filter(|(key, _)| range.contains(key))
        {
            *left = None;
        }
        for key in held {
            let _before = self.written.insert(key, None);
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
