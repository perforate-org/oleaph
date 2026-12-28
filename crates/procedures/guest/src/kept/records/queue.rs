//! Queues: first in, first out.

use std::marker::PhantomData;

use oleaph_data::{Key, Value};

use super::walk::Walk;
use super::{Grown, Records, State};
use crate::call::{Query, Update};
use crate::error::Error;
use crate::kept::path::{Path, ScopeKey, Standard};

/// Values in line: added at the end, and taken from the front. The players
/// that wait for a match, or requests to deal with in order.
///
/// For the most urgent first, or for work that several take a part of and
/// that goes back when one of them fails, use a [`Map`](oleaph_data::Map).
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
#[derive(Debug, Clone)]
pub struct Queue<V> {
    path: Path,
    records: Records,
    value: PhantomData<V>,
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
            value: PhantomData,
        }
    }

    /// The queue for `key`, of as many as there are keys: who waits for one
    /// game. See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self::at(self.path.of(key))
    }

    /// The queue in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self::at(self.path.in_plot(plot))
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
        let values = values.into_iter().map(Value::to_bytes);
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
        let first = self.front(&state)?.step(u64::MAX)?;
        Ok(first
            .map(|record| V::from_bytes(record.into_bytes()))
            .transpose()?)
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
        let mut front = self.front(&state)?;
        let end = state.head.number().saturating_add(limit.into());
        let mut taken = Vec::new();
        while let Some(record) = front.step(end)? {
            taken.push(V::from_bytes(record.into_bytes())?);
        }
        if taken.is_empty() {
            return Ok(taken);
        }
        match front.place() {
            Some((page, place)) => {
                state.head = place;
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

    /// The values from the front on.
    fn front(&self, state: &State) -> Result<Walk<'_>, Error> {
        Ok(Walk::over(&self.records, state.pages.clone())?.at(state.head))
    }
}
