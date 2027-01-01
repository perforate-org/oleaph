//! What a script runs on: the values its keys hold before it.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Bound;

use oleaph_codec::Order;

use super::worked::Recalled;
use crate::command::txn::KeyRange;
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

    /// What each of `keys` holds, in their order: keys that a space
    /// keeps beside its graph, which no call declares. Whoever reads them
    /// from other shards reads all of them at once.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Held>>, Self::Error> {
        keys.iter().map(|key| self.held(key)).collect()
    }

    /// The result for `question` that the call may use where its keys are held
    /// away from their shards, or that it does without.
    ///
    /// # Errors
    ///
    /// When it is not known yet which.
    fn result(&mut self, _question: &[u8]) -> Result<Recalled, Self::Error> {
        Ok(Recalled::Nowhere)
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
            let keys = self.first_between(window.order(), (start, end), take)?;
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

    /// The first `take`, in `order`, of the keys that
    /// [`Holding::keys_between`] finds between two bounds.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn first_between(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Self::Error> {
        match order {
            Order::Ascending => self.some_between(start, end, 0, take),
            Order::Descending => {
                let skip = self.count_between(start, end)?.saturating_sub(take);
                let mut keys = self.some_between(start, end, skip, take)?;
                keys.reverse();
                Ok(keys)
            }
        }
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
pub(super) fn some(keys: impl IntoIterator<Item = Vec<u8>>, skip: u64, take: u64) -> Vec<Vec<u8>> {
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
