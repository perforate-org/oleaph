//! A read-only view of the state at one version.

use std::borrow::Cow;
use std::ops::Bound;

use super::medium::is_ordered;
use super::{Entry, Keys, KvStateOn, Memory, value_at};
use crate::across::Deadline;
use crate::lifetime::alive;
use crate::version::Version;

/// The state as it was at one version.
#[derive(Debug)]
pub struct View<'a, M = Memory> {
    state: &'a KvStateOn<M>,
    at: Version,
    /// The moment it judges deadlines at.
    moment: Deadline,
}

impl<M> Clone for View<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for View<'_, M> {}

impl<'a, M> View<'a, M> {
    /// `state` at version `at`, judging deadlines at `moment`.
    pub(super) const fn new(state: &'a KvStateOn<M>, at: Version, moment: Deadline) -> Self {
        Self { state, at, moment }
    }
}

impl<'a, M: Keys> View<'a, M> {
    /// The version it shows.
    #[must_use]
    pub const fn at(self) -> Version {
        self.at
    }

    /// The moment it judges deadlines at.
    #[must_use]
    pub const fn moment(self) -> Deadline {
        self.moment
    }

    /// The value of `key` at this version, if it is there at its moment.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn get(self, key: &[u8]) -> Result<Option<Cow<'a, [u8]>>, M::Error> {
        let versions = self.state.keys.versions(key, self.state.version)?;
        Ok(versions
            .and_then(|versions| value_at(versions, self.at))
            .and_then(|stored| alive(stored, self.moment)))
    }

    /// The entries with keys between `start` and `end` at this version
    /// whose values are there at its moment, in key order. An empty or
    /// reversed range yields nothing.
    pub fn range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Entry<'a>, M::Error>> + 'a {
        let moment = self.moment;
        self.stored_range(start, end)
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
        let at = self.at;
        self.state
            .histories(start, end)
            .filter_map(move |record| match record {
                Ok((key, history)) => Some(Ok((key, value_at(history, at)?))),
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
        if self.at == self.state.version {
            return self.state.keys.holding(start, end, self.at);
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
        if self.at == self.state.version {
            let found = self.state.keys.nth_holding(start, index, self.at)?;
            // Within the end as a range from just past the key would be.
            return Ok(found.filter(|key| is_ordered(Bound::Excluded(key), end)));
        }
        let skip = usize::try_from(index).unwrap_or(usize::MAX);
        let found = self.stored_range(start, end).nth(skip);
        found.map(|record| record.map(|(key, _)| key)).transpose()
    }
}
