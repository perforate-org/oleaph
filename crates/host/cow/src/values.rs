//! Values, and what those that pack are kept as.

use std::borrow::Cow;
use std::fmt;

use super::{Weigh, Weight};

/// How many bytes the head of a packed value takes.
pub const HEAD: usize = 8;

/// The bytes a value packs to: its head and the rest.
pub type Parts<'v> = ([u8; HEAD], &'v [u8]);

/// A value that packs into bytes, as most do: a small one takes no more than
/// those in its leaf, and a large one an allocation of its own.
pub trait Pack: Weigh + Clone {
    /// What it packs to, unless it is to be kept as it is.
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

/// A value lent as it is kept.
#[expect(
    clippy::exhaustive_enums,
    reason = "a value is kept in one of the two ways"
)]
pub enum Lent<'v, V> {
    /// As what it packs to.
    Packed(Parts<'v>),
    /// As it is.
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
