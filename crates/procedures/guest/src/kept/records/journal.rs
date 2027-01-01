//! Journals: records that are only ever added.

use std::ops::{Bound, Range, RangeBounds};
use std::time::Duration;

use oleaph_data::{Key, Map, Path, ScopeKey, Standard, Value};

use super::walk::Walk;
use super::{Grown, Records, State};
use crate::call::{Query, Update};
use crate::error::Error;

/// The most pages one write lets go of, beside as many as it took: a journal
/// told to keep less than it did shrinks over a few writes.
const RELEASED: u32 = 64;

/// Records in the order they came, each with a number: the messages of a
/// room, the versions of a note, or what was done and by whom.
///
/// The first is number 0. A record stays as it was written, and its number is
/// never another's, so who read up to number 120 goes on from 121. What to
/// change or to take out one by one goes in a [`Map`].
///
/// It keeps all of them, or as [`Self::max_len`] and [`Self::max_age`] say.
/// Records lie one after another in pages, so adding many at once and reading
/// many in a row take little.
///
/// ```
/// use oleaph_procedure::{Error, Journal, Update};
///
/// fn messages(room: &str) -> Journal<String> {
///     Journal::named("messages").max_len(10_000).of(room)
/// }
///
/// /// Says `text` in a room: its last 50 messages.
/// fn say(update: &mut Update<'_>, room: &str, text: String) -> Result<Vec<(u64, String)>, Error> {
///     messages(room).append(update, &text)?;
///     messages(room).last(update, 50)
/// }
/// ```
#[derive(Debug)]
pub struct Journal<V> {
    path: Path,
    records: Records<V>,
    keeps: Keeps,
}

impl<V> Clone for Journal<V> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            records: self.records.clone(),
            keeps: self.keeps,
        }
    }
}

/// What of a journal is kept: all without a limit.
#[derive(Debug, Clone, Copy, Default)]
struct Keeps {
    len: Option<u64>,
    age: Option<Duration>,
}

impl Keeps {
    /// The first record to be read, of those up to `next`.
    fn first(self, next: u64) -> u64 {
        self.len.map_or(0, |len| next.saturating_sub(len))
    }

    /// Whether a record that came at `came` is still to be read at `now`.
    fn lives(self, came: u64, now: u64) -> bool {
        let age = self.age.map_or(u128::MAX, |age| age.as_millis());
        u128::from(came).saturating_add(age) > u128::from(now)
    }
}

impl<V: Value> Journal<V> {
    /// The journal `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    /// The journal at `path`.
    pub(crate) fn at(path: Path) -> Self {
        Self {
            records: Records::of(path.holding(Standard::Journal)),
            path,
            keeps: Keeps::default(),
        }
    }

    /// The same journal, of which only the last `len` records are kept.
    #[must_use]
    pub const fn max_len(mut self, len: u64) -> Self {
        self.keeps.len = Some(len);
        self
    }

    /// The same journal, of which a record is kept for `age`. The database
    /// frees what older ones took by itself.
    #[must_use]
    pub const fn max_age(mut self, age: Duration) -> Self {
        self.keeps.age = Some(age);
        self
    }

    /// The journal for `key`, of as many as there are keys: the messages of
    /// one room. See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        self.over(self.path.of(key))
    }

    /// The journal in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        self.over(self.path.in_plot(plot))
    }

    /// The same journal, whose records are in the format that the change `number`
    /// of the app made, or in one that a later change here makes: see
    /// [`Map::settled`].
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        let values = self.records.values().clone().settled(number);
        Self {
            records: Records::of(values),
            ..self
        }
    }

    /// The bytes that every key of the journal begins with: what a procedure
    /// that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.records.prefix()
    }

    /// Adds `value` at the end: its number.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn append(&self, update: &mut Update<'_>, value: &V) -> Result<u64, Error> {
        Ok(self.extend(update, [value])?.start)
    }

    /// Adds each of `values` at the end: their numbers.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn extend<'value>(
        &self,
        update: &mut Update<'_>,
        values: impl IntoIterator<Item = &'value V>,
    ) -> Result<Range<u64>, Error>
    where
        V: 'value,
    {
        let now = update.now();
        let mut state = self.records.state()?;
        let first = state.next;
        let grown = self
            .records
            .append(&mut state, values, (now, self.keeps.age))?;
        match (grown, self.keeps.age) {
            (Grown::No, None) => {}
            // Its last page may expire, and the number with it.
            (Grown::No, Some(_)) => self.records.hold(&state)?,
            (Grown::By(pages), _) => {
                let start = self.outlived(&state, now, pages.saturating_add(RELEASED))?;
                self.records.release(&mut state, start)?;
            }
        }
        Ok(first..state.next)
    }

    /// The record `number`, if there was one and it is kept.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or what the record holds is no `V`.
    pub fn get(&self, query: &Query<'_>, number: u64) -> Result<Option<V>, Error> {
        let found = self.range(query, &(number..=number), 1)?.pop();
        Ok(found.map(|(_, value)| value))
    }

    /// The last `limit` records with their numbers, in order.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn last(&self, query: &Query<'_>, limit: u32) -> Result<Vec<(u64, V)>, Error> {
        let state = self.records.state()?;
        let first = state.next.saturating_sub(limit.into());
        self.read(query.now(), &state, first..state.next, limit)
    }

    /// The first `limit` records whose numbers are in `bounds`, with those, in
    /// order.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn range(
        &self,
        query: &Query<'_>,
        bounds: &impl RangeBounds<u64>,
        limit: u32,
    ) -> Result<Vec<(u64, V)>, Error> {
        let state = self.records.state()?;
        self.read(query.now(), &state, numbers(bounds), limit)
    }

    /// The last `limit` records whose numbers are in `bounds`, with those, the
    /// last one first.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn range_back(
        &self,
        query: &Query<'_>,
        bounds: &impl RangeBounds<u64>,
        limit: u32,
    ) -> Result<Vec<(u64, V)>, Error> {
        let state = self.records.state()?;
        let Range { start, end } = numbers(bounds);
        let end = end.min(state.next);
        // No number is left out, but for those of records no longer kept.
        let start = start.max(end.saturating_sub(limit.into()));
        let mut read = self.read(query.now(), &state, start..end, limit)?;
        read.reverse();
        Ok(read)
    }

    /// Takes every record out. The next one's number goes on from theirs.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn clear(&self, _update: &mut Update<'_>) -> Result<(), Error> {
        self.records.clear()
    }

    /// Removes the journal, as if there had never been one: it takes no space,
    /// and the next record is number 0.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn remove(&self, _update: &mut Update<'_>) -> Result<(), Error> {
        self.records.erase()
    }

    pub(crate) const fn records(&self) -> &Records<V> {
        &self.records
    }

    fn over(&self, path: Path) -> Self {
        Self {
            keeps: self.keeps,
            records: self.records.moved(path.under(Standard::Journal)),
            path,
        }
    }

    /// The first `limit` records of `numbers` that are kept at `now`.
    fn read(
        &self,
        now: u64,
        state: &State,
        numbers: Range<u64>,
        limit: u32,
    ) -> Result<Vec<(u64, V)>, Error> {
        let mut read = Vec::new();
        let start = numbers.start.max(self.keeps.first(state.next));
        if start >= numbers.end.min(state.next) || limit == 0 {
            return Ok(read);
        }
        let mut walk = Walk::from(&self.records, state, start)?;
        while let Some(record) = walk.step(numbers.end)? {
            if self.keeps.lives(record.came(), now) {
                read.push((record.number(), self.records.value(record)?));
            }
            if u32::try_from(read.len()).is_ok_and(|len| len >= limit) {
                break;
            }
        }
        Ok(read)
    }

    /// The first page of `state` that has a record to keep, or that comes
    /// after `most` that have none.
    fn outlived(&self, state: &State, now: u64, most: u32) -> Result<u32, Error> {
        let first = self.keeps.first(state.next);
        let mut start = state.pages.start;
        for _ in 0..most {
            match self.records.page(start)? {
                _ if state.last().is_none_or(|last| start >= last) => break,
                None => {
                    let next = start.saturating_add(1);
                    let living = self.records.living(&(next..state.pages.end))?;
                    start = living.max(next);
                }
                Some(page) if page.next() <= first || !self.keeps.lives(page.last(), now) => {
                    start = start.saturating_add(1);
                }
                Some(_) => break,
            }
        }
        Ok(start)
    }
}

impl<V: Value + 'static> Journal<V> {
    /// The same journal, whose records the change `number` of the app gives
    /// another format, as [`Map::change`] does a map's values.
    /// Each keeps its number, and when it came.
    ///
    /// ```
    /// use oleaph_procedure::Journal;
    ///
    /// // Seconds, and since the change 2 milliseconds.
    /// let waits: Journal<u64> = Journal::<u32>::named("waits").change(
    ///     2,
    ///     |seconds| u64::from(seconds) * 1000,
    ///     |ms| u32::try_from(ms / 1000).unwrap_or(u32::MAX),
    /// );
    /// ```
    #[must_use]
    pub fn change<W: Value + 'static>(
        self,
        number: u32,
        up: fn(V) -> W,
        down: fn(&W) -> V,
    ) -> Journal<W> {
        self.changed(|values| values.change(number, up, down))
    }

    /// The same as [`change`](Self::change), with no way back: see
    /// [`Map::change_for_good`].
    #[must_use]
    pub fn change_for_good<W: Value + 'static>(self, number: u32, up: fn(V) -> W) -> Journal<W> {
        self.changed(|values| values.change_for_good(number, up))
    }

    fn changed<W: Value>(self, change: impl FnOnce(Map<u32, V>) -> Map<u32, W>) -> Journal<W> {
        Journal {
            records: Records::of(change(self.records.values().clone())),
            path: self.path,
            keeps: self.keeps,
        }
    }
}

/// The numbers in `bounds`.
fn numbers(bounds: &impl RangeBounds<u64>) -> Range<u64> {
    let start = match bounds.start_bound() {
        Bound::Included(first) => *first,
        Bound::Excluded(before) => before.saturating_add(1),
        Bound::Unbounded => 0,
    };
    let end = match bounds.end_bound() {
        Bound::Included(last) => last.saturating_add(1),
        Bound::Excluded(end) => *end,
        Bound::Unbounded => u64::MAX,
    };
    start..end
}
