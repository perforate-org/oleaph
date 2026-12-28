//! Sets: whether something is there, and nothing more about it.

use std::ops::RangeBounds;

use oleaph_data::{Key, Map};

use crate::call::{Query, Update};
use crate::error::Error;
use crate::kept::path::{Path, ScopeKey, Standard};

/// The things of type `T` that are in it, each once and in order: who liked
/// a post, or what a user has read.
///
/// ```
/// use oleaph_procedure::{Error, Set, Update};
///
/// /// Who likes each post.
/// fn likes() -> Set<String> {
///     Set::named("likes")
/// }
///
/// fn like(update: &mut Update<'_>, post: u64, user: &String) -> Result<bool, Error> {
///     likes().of(&post).insert(update, user)
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Set<T> {
    path: Path,
    items: Map<T, ()>,
}

impl<T: Key> Set<T> {
    /// The set `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    /// The set at `path`.
    pub(crate) fn at(path: Path) -> Self {
        Self {
            items: path.holding(Standard::Set),
            path,
        }
    }

    /// The set for `key`, of as many as there are keys: those who like one
    /// post. See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self::at(self.path.of(key))
    }

    /// The set in the plot `plot`. See [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self::at(self.path.in_plot(plot))
    }

    /// The bytes that every key of the set begins with: what a procedure that
    /// reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.items.prefix()
    }

    /// Whether `item` is in the set.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn contains(&self, query: &Query<'_>, item: &T) -> Result<bool, Error> {
        Ok(query.get(&self.items, item)?.is_some())
    }

    /// Puts `item` in the set: whether it was not there before.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn insert(&self, update: &mut Update<'_>, item: &T) -> Result<bool, Error> {
        Ok(update.put(&self.items, item, &())?.is_none())
    }

    /// Takes `item` out of the set: whether it was there.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn remove(&self, update: &mut Update<'_>, item: &T) -> Result<bool, Error> {
        Ok(update.remove(&self.items, item)?.is_some())
    }

    /// The first `limit` items in `bounds`, in order.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or what the set holds are not `T`s.
    pub fn range(
        &self,
        query: &Query<'_>,
        bounds: &impl RangeBounds<T>,
        limit: u32,
    ) -> Result<Vec<T>, Error> {
        query.range(&self.items, bounds, limit).map(items)
    }

    /// The last `limit` items in `bounds`, the last one first.
    ///
    /// # Errors
    ///
    /// As [`Self::range`].
    pub fn range_back(
        &self,
        query: &Query<'_>,
        bounds: &impl RangeBounds<T>,
        limit: u32,
    ) -> Result<Vec<T>, Error> {
        query.range_back(&self.items, bounds, limit).map(items)
    }

    /// Takes the first `limit` items in `bounds` out of the set: how many
    /// there were, as [`Update::remove_range`] says it.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn remove_range(
        &self,
        update: &mut Update<'_>,
        bounds: &impl RangeBounds<T>,
        limit: u32,
    ) -> Result<u32, Error> {
        update.remove_range(&self.items, bounds, limit)
    }
}

/// The items that the keys of `entries` are.
fn items<T>(entries: Vec<(T, ())>) -> Vec<T> {
    entries.into_iter().map(|(item, ())| item).collect()
}
