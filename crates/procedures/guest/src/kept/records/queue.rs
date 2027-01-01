//! Queues: first in, first out.

use oleaph_data::{Key, Map, Path, ScopeKey, Standard, Value};

use super::walk::Walk;
use super::{Grown, Records};
use crate::call::{Query, Update};
use crate::error::Error;

/// Values in line: added at the end, and taken from the front. The players
/// that wait for a match, or requests to deal with in order.
///
/// For the most urgent first, or for work that several take a part of and
/// that goes back when one of them fails, use a [`Map`].
///
/// ```
/// use oleaph_procedure::{Error, Queue, Update};
///
/// /// Has a player wait: the two that are to play, once there are two.
/// fn wait(update: &mut Update<'_>, player: String) -> Result<Vec<String>, Error> {
///     let waiting = Queue::<String>::named("waiting");
///     waiting.push(update, &player)?;
///     if waiting.len(update)? < 2 {
///         return Ok(Vec::new());
///     }
///     waiting.pop_many(update, 2)
/// }
/// ```
#[derive(Debug)]
pub struct Queue<V> {
    path: Path,
    records: Records<V>,
}

impl<V> Clone for Queue<V> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            records: self.records.clone(),
        }
    }
}

impl<V: Value> Queue<V> {
    /// The queue `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    /// The queue at `path`.
    pub(crate) fn at(path: Path) -> Self {
        Self {
            records: Records::of(path.holding(Standard::Queue)),
            path,
        }
    }

    /// The queue for `key`, of as many as there are keys: who waits for one
    /// game. See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        self.over(self.path.of(key))
    }

    /// The queue in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        self.over(self.path.in_plot(plot))
    }

    /// The same queue, whose values are in the format that the change `number`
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

    /// The bytes that every key of the queue begins with: what a procedure
    /// that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.records.prefix()
    }

    /// How many values are in it.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn len(&self, _query: &Query<'_>) -> Result<u64, Error> {
        let state = self.records.state()?;
        Ok(state.next.saturating_sub(state.head.number()))
    }

    /// Whether it has no value.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn is_empty(&self, query: &Query<'_>) -> Result<bool, Error> {
        Ok(self.len(query)? == 0)
    }

    /// Adds `value` at the end.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn push(&self, update: &mut Update<'_>, value: &V) -> Result<(), Error> {
        self.extend(update, [value])
    }

    /// Adds each of `values` at the end.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn extend<'value>(
        &self,
        _update: &mut Update<'_>,
        values: impl IntoIterator<Item = &'value V>,
    ) -> Result<(), Error>
    where
        V: 'value,
    {
        let mut state = self.records.state()?;
        // Nobody asks when a value came, so that is not told apart.
        match self.records.append(&mut state, values, (0, None))? {
            Grown::No => Ok(()),
            Grown::By(_) => self.records.hold(&state),
        }
    }

    /// The value at the front, which stays there.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value is no `V`.
    pub fn peek(&self, _query: &Query<'_>) -> Result<Option<V>, Error> {
        let state = self.records.state()?;
        let first = Walk::front(&self.records, &state)?.step(u64::MAX)?;
        first.map(|record| self.records.value(record)).transpose()
    }

    /// Takes the value at the front.
    ///
    /// # Errors
    ///
    /// As [`Self::peek`].
    pub fn pop(&self, update: &mut Update<'_>) -> Result<Option<V>, Error> {
        Ok(self.pop_many(update, 1)?.pop())
    }

    /// Takes the first `limit` values, or as many as there are, in order.
    ///
    /// # Errors
    ///
    /// As [`Self::peek`].
    pub fn pop_many(&self, _update: &mut Update<'_>, limit: u32) -> Result<Vec<V>, Error> {
        let mut state = self.records.state()?;
        let mut front = Walk::front(&self.records, &state)?;
        let end = state.head.number().saturating_add(limit.into());
        let mut taken = Vec::new();
        while let Some(record) = front.step(end)? {
            taken.push(self.records.value(record)?);
        }
        if taken.is_empty() {
            return Ok(taken);
        }
        match front.place() {
            Some((page, place, times)) => {
                (state.head, state.times) = (place, times);
                self.records.release(&mut state, page)?;
            }
            None => self.records.erase()?,
        }
        Ok(taken)
    }

    /// Takes every value out.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn clear(&self, _update: &mut Update<'_>) -> Result<(), Error> {
        self.records.erase()
    }

    pub(crate) const fn records(&self) -> &Records<V> {
        &self.records
    }

    /// The same queue at `path`.
    fn over(&self, path: Path) -> Self {
        Self {
            records: self.records.moved(path.under(Standard::Queue)),
            path,
        }
    }
}

impl<V: Value + 'static> Queue<V> {
    /// The same queue, whose values the change `number` of the app gives
    /// another format, as [`Map::change`] does a map's values.
    #[must_use]
    pub fn change<W: Value + 'static>(
        self,
        number: u32,
        up: fn(V) -> W,
        down: fn(&W) -> V,
    ) -> Queue<W> {
        self.changed(|values| values.change(number, up, down))
    }

    /// The same as [`change`](Self::change), with no way back: see
    /// [`Map::change_for_good`].
    #[must_use]
    pub fn change_for_good<W: Value + 'static>(self, number: u32, up: fn(V) -> W) -> Queue<W> {
        self.changed(|values| values.change_for_good(number, up))
    }

    fn changed<W: Value>(self, change: impl FnOnce(Map<u32, V>) -> Map<u32, W>) -> Queue<W> {
        Queue {
            records: Records::of(change(self.records.values().clone())),
            path: self.path,
        }
    }
}
