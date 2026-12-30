//! The values of a leaf, the small ones packed in one buffer.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use super::packed::Packed;
use super::{Weigh, Weight};

/// How many bytes the head of a packed value takes.
pub const HEAD: usize = 8;

/// The bytes a value packs to: its head and the rest.
pub type Parts<'v> = ([u8; HEAD], &'v [u8]);

/// A value that packs into a few bytes while it is small, as most are: a
/// value apart costs an allocation or more, and its place in the leaf.
pub trait Pack: Weigh + Clone {
    /// What it packs to, unless it is to be kept apart.
    fn pack(&self) -> Option<Parts<'_>>;

    /// The value that packs to these.
    fn unpack(parts: Parts<'_>) -> Self;

    /// What the value that packs to these weighs under `key`.
    fn weight_of(parts: Parts<'_>, key: &[u8]) -> Weight;
}

impl<V: Pack + fmt::Debug> fmt::Debug for Lent<'_, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.whole().fmt(f)
    }
}

impl<V: Pack + PartialEq> PartialEq for Lent<'_, V> {
    fn eq(&self, other: &Self) -> bool {
        self.whole() == other.whole()
    }
}

/// Values in a row. One that packs lies in a buffer with the others, and
/// one that does not is shared with the copies of the row until a write
/// changes it there.
#[derive(Clone)]
pub(super) struct Values<V> {
    /// What each packs to: nothing for one kept apart.
    packed: Packed,
    /// Those kept apart, each with its place in the row, in order.
    apart: Vec<(usize, Arc<V>)>,
}

/// A value lent as it is kept.
#[expect(
    clippy::exhaustive_enums,
    reason = "a value is kept in one of the two ways"
)]
pub enum Lent<'v, V> {
    /// Beside others, as what it packs to.
    Packed(Parts<'v>),
    /// On its own.
    Apart(&'v V),
}

impl<V> Copy for Lent<'_, V> {}

impl<V> Clone for Lent<'_, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'v, V: Pack> Lent<'v, V> {
    /// The value itself.
    #[must_use]
    pub fn whole(self) -> Cow<'v, V> {
        match self {
            Self::Packed(parts) => Cow::Owned(V::unpack(parts)),
            Self::Apart(value) => Cow::Borrowed(value),
        }
    }

    /// What it weighs under `key`.
    pub(crate) fn weight(self, key: &[u8]) -> Weight {
        match self {
            Self::Packed(parts) => V::weight_of(parts, key),
            Self::Apart(value) => value.weight(key),
        }
    }
}

impl<V> Values<V> {
    /// None.
    pub(super) const fn new() -> Self {
        Self {
            packed: Packed::new(),
            apart: Vec::new(),
        }
    }

    /// How many it holds.
    pub(super) const fn len(&self) -> usize {
        self.packed.len()
    }

    /// Where the one at `at` is among those kept apart, or would go.
    fn place(&self, at: usize) -> Result<usize, usize> {
        self.apart.binary_search_by_key(&at, |(place, _)| *place)
    }

    /// Moves the places of those kept apart, from the `from`-th on.
    fn shift(&mut self, from: usize, moved: impl Fn(usize) -> usize) {
        for (place, _) in self.apart.get_mut(from..).unwrap_or_default() {
            *place = moved(*place);
        }
    }

    /// The one at `at`.
    pub(super) fn get(&self, at: usize) -> Option<Lent<'_, V>> {
        if let Some((head, rest)) = self.packed.get(at)?.split_first_chunk() {
            return Some(Lent::Packed((*head, rest)));
        }
        let (_, value) = self.apart.get(self.place(at).ok()?)?;
        Some(Lent::Apart(value))
    }

    /// Splits off those from `at` on.
    pub(super) fn split_off(&mut self, at: usize) -> Self {
        let from = self.place(at).unwrap_or_else(|from| from);
        let mut right = Self {
            packed: self.packed.split_off(at),
            apart: self.apart.split_off(from),
        };
        right.shift(0, |place| place.saturating_sub(at));
        right
    }

    /// Takes those of `more` after its own.
    pub(super) fn append(&mut self, mut more: Self) {
        let len = self.len();
        more.shift(0, |place| place.saturating_add(len));
        self.packed.append(&more.packed);
        self.apart.append(&mut more.apart);
    }
}

#[cfg(test)]
impl<V> Values<V> {
    /// How many it shares with `other`, a copy of the row.
    pub(super) fn shares(&self, other: &Self) -> usize {
        let both = self.apart.iter().zip(&other.apart);
        both.filter(|((_, one), (_, two))| Arc::ptr_eq(one, two))
            .count()
    }
}

impl<V: Clone> Values<V> {
    /// The one at `at`, to change, if it is kept apart.
    pub(super) fn apart_mut(&mut self, at: usize) -> Option<&mut V> {
        let place = self.place(at).ok()?;
        let (_, value) = self.apart.get_mut(place)?;
        Some(Arc::make_mut(value))
    }
}

impl<V: Pack> Values<V> {
    /// What the one at `at` weighs under `key`.
    pub(super) fn weight(&self, at: usize, key: &[u8]) -> Weight {
        self.get(at).map_or(Weight::ZERO, |value| value.weight(key))
    }

    /// Puts `value` at `at`, before those from `at` on.
    pub(super) fn insert(&mut self, at: usize, value: V) {
        let from = self.place(at).unwrap_or_else(|from| from);
        self.shift(from, |place| place.saturating_add(1));
        if let Some((head, rest)) = value.pack() {
            self.packed.insert(at, &[&head, rest]);
        } else {
            self.packed.insert(at, &[]);
            self.apart.insert(from, (at, Arc::new(value)));
        }
    }

    /// Takes the one at `at` out.
    pub(super) fn remove(&mut self, at: usize) -> Option<V> {
        let value = match self.place(at) {
            Ok(place) => Arc::unwrap_or_clone(self.apart.remove(place).1),
            Err(_) => self.get(at)?.whole().into_owned(),
        };
        let _gone = self.packed.remove(at);
        let from = self.place(at).unwrap_or_else(|from| from);
        self.shift(from, |place| place.saturating_sub(1));
        Some(value)
    }

    /// Changes the one at `at` by `change`, and packs it or keeps it apart
    /// as it is then.
    pub(super) fn change<R>(&mut self, at: usize, change: impl FnOnce(&mut V) -> R) -> Option<R> {
        match self.place(at) {
            Ok(place) => {
                let (_, value) = self.apart.get_mut(place)?;
                let value = Arc::make_mut(value);
                let changed = change(value);
                if let Some((head, rest)) = value.pack() {
                    self.packed.replace(at, &[&head, rest]);
                    drop(self.apart.remove(place));
                }
                Some(changed)
            }
            Err(place) => {
                let mut value = self.get(at)?.whole().into_owned();
                let changed = change(&mut value);
                if let Some((head, rest)) = value.pack() {
                    self.packed.replace(at, &[&head, rest]);
                } else {
                    self.packed.replace(at, &[]);
                    self.apart.insert(place, (at, Arc::new(value)));
                }
                Some(changed)
            }
        }
    }
}
