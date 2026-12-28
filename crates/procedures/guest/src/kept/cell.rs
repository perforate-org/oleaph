//! Cells: one value.

use std::time::Duration;

use oleaph_data::{Counter, Key, Map, Value};

use crate::call::{Query, Update};
use crate::error::Error;
use crate::kept::path::{Path, ScopeKey, Standard};

/// One value of type `V`, or none: an app's settings, how often a page was
/// seen, or the state of a game's room.
///
/// It is written whole each time, so it suits what is small: 64 KiB at most,
/// as a guide.
///
/// ```
/// use oleaph_procedure::{Cell, Error, Update};
///
/// fn views() -> Cell<i64> {
///     Cell::named("views")
/// }
///
/// fn seen(update: &mut Update<'_>, page: &str) -> Result<i64, Error> {
///     views().of(page).add(update, 1)
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Cell<V> {
    path: Path,
    held: Map<(), V>,
}

impl<V: Value> Cell<V> {
    /// The cell `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    /// The cell at `path`.
    pub(crate) fn at(path: Path) -> Self {
        Self {
            held: path.holding(Standard::Cell),
            path,
        }
    }

    /// The cell for `key`, of as many as there are keys: the state of one
    /// room. See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self::at(self.path.of(key))
    }

    /// The cell in the plot `plot`. See [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self::at(self.path.in_plot(plot))
    }

    /// The cell's key: what a procedure that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.held.prefix()
    }

    /// The value it holds, if any.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value is not a `V`.
    pub fn get(&self, query: &Query<'_>) -> Result<Option<V>, Error> {
        query.get(&self.held, &())
    }

    /// Has it hold `value`, which lasts: the value it held.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the value it held is not a `V`.
    pub fn set(&self, update: &mut Update<'_>, value: &V) -> Result<Option<V>, Error> {
        update.put(&self.held, &(), value)
    }

    /// Has it hold `value` for as long as `expires_in`, as
    /// [`Update::put_expiring`] does: the value it held.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub fn set_expiring(
        &self,
        update: &mut Update<'_>,
        value: &V,
        expires_in: Duration,
    ) -> Result<Option<V>, Error> {
        update.put_expiring(&self.held, &(), value, expires_in)
    }

    /// Has it hold nothing: the value it held.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub fn take(&self, update: &mut Update<'_>) -> Result<Option<V>, Error> {
        update.remove(&self.held, &())
    }

    /// Adds `by` to the number it holds, none being zero: the sum.
    ///
    /// # Errors
    ///
    /// When the database refuses it: it holds no integer, or the sum would
    /// overflow.
    pub fn add(&self, update: &mut Update<'_>, by: i64) -> Result<i64, Error>
    where
        V: Counter,
    {
        update.add(&self.held, &(), by)
    }
}
