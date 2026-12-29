//! The state as it was at one version, to read.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_cow::Packed;

use super::clock::Seen;
use super::medium::leading;
use super::{Depth, History, Keys, Memory};
use crate::across::Deadline;
use crate::command::txn::{KeyRange, is_ordered};
use crate::lifetime::{Lifetime, Stored, alive};
use crate::span::Window;
use crate::version::Version;

/// The state as it was at one version.
#[derive(Debug)]
pub struct View<'a, M = Memory> {
    keys: &'a M,
    /// The newest version of the state, which `keys` hold none past.
    newest: Version,
    seen: Seen<'a>,
}

impl<M> Clone for View<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for View<'_, M> {}

/// A key and its value.
pub type Entry<'a> = (Cow<'a, [u8]>, Cow<'a, [u8]>);

impl<'a, M> View<'a, M> {
    /// What `keys`, of a state whose newest version is `newest`, hold of the
    /// versions `seen`.
    pub(super) const fn new(keys: &'a M, newest: Version, seen: Seen<'a>) -> Self {
        Self { keys, newest, seen }
    }
}

impl<'a, M: Keys> View<'a, M> {
    /// The version it shows.
    #[must_use]
    pub const fn at(self) -> Version {
        self.seen.at()
    }

    /// Whether it shows what `version` wrote: every version up to the one
    /// it shows, and, as of a moment, the later ones that had committed
    /// by then.
    #[must_use]
    pub fn sees(self, version: Version) -> bool {
        self.seen.sees(version)
    }

    /// The moment it judges deadlines at.
    #[must_use]
    pub const fn moment(self) -> Deadline {
        self.seen.moment()
    }

    /// How far back it reads.
    const fn depth(self) -> Depth {
        Depth::back_to(self.at(), self.newest)
    }

    /// What a key with `history` holds in this view, as the state stores
    /// it.
    fn shown(self, history: History<'a>) -> Option<Cow<'a, [u8]>> {
        let last = self.seen.last_of(&history);
        history.into_value(last)
    }

    /// The value of `key` at this version, if it is there at its moment.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn get(self, key: &[u8]) -> Result<Option<Cow<'a, [u8]>>, M::Error> {
        let versions = self.keys.versions(key, self.depth())?;
        Ok(versions
            .and_then(|versions| self.shown(versions))
            .and_then(|stored| alive(stored, self.seen.moment())))
    }

    /// Has `see` see the value of each of `keys`, as [`View::get`] gives it,
    /// with its place among them. Keys that ascend may be found together.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn get_each(
        self,
        keys: &Packed,
        mut see: impl FnMut(usize, Option<&[u8]>),
    ) -> Result<(), M::Error> {
        self.keys.versions_each(keys, self.depth(), |place, kept| {
            let stored = kept.and_then(|history| self.shown(history));
            let value = stored.and_then(|stored| alive(stored, self.seen.moment()));
            see(place, value.as_deref());
        })
    }

    /// The value of `key` at this version and its lifetime, alive or not.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn stored(self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, M::Error> {
        let versions = self.keys.versions(key, self.depth())?;
        let shown = versions.and_then(|versions| self.shown(versions));
        Ok(shown
            .as_deref()
            .and_then(Stored::read)
            .map(|stored| (stored.value().to_vec(), stored.lifetime())))
    }

    /// The entries with keys between `start` and `end` at this version
    /// whose values are there at its moment, in key order. An empty or
    /// reversed range yields nothing.
    pub fn range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        self.walk(Order::Ascending, start, end)
    }

    /// The entries `window` asks for, as [`View::range`] reads them.
    pub fn window(
        self,
        window: &Window,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a + use<'a, M> {
        let span = window.span();
        let start = Bound::Included(span.start());
        let mut entries = self.walk(window.order(), start, span.end().bound());
        let mut left = window.limit();
        std::iter::from_fn(move || {
            if left.is_reached() {
                return None;
            }
            let entry = entries.next()?;
            if let Ok((key, value)) = &entry {
                left = left.after(key, value);
            }
            Some(entry)
        })
    }

    /// The entries as [`View::range`] reads them, in `order`.
    fn walk(
        self,
        order: Order,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a + use<'a, M> {
        let moment = self.seen.moment();
        self.stored_in(order, start, end)
            .filter_map(move |record| match record {
                Ok((key, stored)) => Some(Ok((key, alive(stored, moment)?))),
                Err(error) => Some(Err(error)),
            })
    }

    /// The entries as [`View::range`] reads them, but with their values
    /// as the state stores them, lifetime and all: alive or not.
    pub(super) fn stored_range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        self.stored_in(Order::Ascending, start, end)
    }

    /// The entries as [`View::stored_range`] reads them, in `order`.
    fn stored_in(
        self,
        order: Order,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a + use<'a, M> {
        self.keys
            .walk(order, (start, end), self.depth())
            .filter_map(move |record| match record {
                Ok((key, history)) => Some(Ok((key, self.shown(history)?))),
                Err(error) => Some(Err(error)),
            })
    }

    /// How many keys between `start` and `end` hold a value at this
    /// version, alive or not: as [`View::range`] reads them but for their
    /// lifetimes. At the newest version from the medium's tally, if it
    /// keeps one; at older ones by walking them.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn count_stored(self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, M::Error> {
        if self.at() == self.newest {
            return self.keys.holding(start, end, self.at());
        }
        self.stored_range(start, end)
            .try_fold(0_u64, |count, record| {
                record.map(|_| count.saturating_add(1))
            })
    }

    /// The key at `index`, from zero, among those [`View::count_stored`]
    /// counts between `start` and `end`.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn nth_stored(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Cow<'a, [u8]>>, M::Error> {
        if self.at() == self.newest {
            let found = self.keys.nth_holding(start, index, self.at())?;
            // Within the end as a range from just past the key would be.
            return Ok(found.filter(|key| is_ordered(Bound::Excluded(key), end)));
        }
        let skip = usize::try_from(index).unwrap_or(usize::MAX);
        let found = self.stored_range(start, end).nth(skip);
        found.map(|record| record.map(|(key, _)| key)).transpose()
    }

    /// The first `take` of the keys [`View::count_stored`] counts between
    /// two bounds, in `order`.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub(super) fn first_stored(
        self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, M::Error> {
        if self.at() == self.newest {
            let range = KeyRange::new(start, end);
            return leading(self.keys, (order, range, take), self.newest);
        }
        self.stored_in(order, start, end)
            .take(usize::try_from(take).unwrap_or(usize::MAX))
            .map(|record| record.map(|(key, _)| key.into_owned()))
            .collect()
    }
}
