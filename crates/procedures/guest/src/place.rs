//! Where a map lies: in the app's space, as a procedure names keys, or
//! outside it, among the keys the namespace grants the app.

use oleaph_data::{Key, Map, Value};

use crate::__bindings::oleaph::db::{keys, shared};

/// A map a procedure reads and writes: a [`Map`] lies in its app's
/// space; a [`Shared`] one lies outside it, among the keys the namespace
/// grants the app, which a call must declare.
pub trait Placed {
    /// Its keys.
    type Key: Key;
    /// Its values.
    type Value: Value;

    #[doc(hidden)]
    fn __map(&self) -> &Map<Self::Key, Self::Value>;

    #[doc(hidden)]
    fn __place(&self) -> Place;
}

#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Own,
    Shared,
}

impl<K: Key, V: Value> Placed for Map<K, V> {
    type Key = K;
    type Value = V;

    fn __map(&self) -> &Self {
        self
    }

    fn __place(&self) -> Place {
        Place::Own
    }
}

/// A map that lies outside the app's space, its keys named as they are:
/// the namespace must grant the app its keys, and a call must declare
/// them.
#[derive(Debug, Clone, Copy)]
pub struct Shared<'map, K, V>(&'map Map<K, V>);

impl<'map, K, V> Shared<'map, K, V> {
    /// `map`, outside the app's space.
    #[must_use]
    pub const fn of(map: &'map Map<K, V>) -> Self {
        Self(map)
    }
}

impl<K: Key, V: Value> Placed for Shared<'_, K, V> {
    type Key = K;
    type Value = V;

    fn __map(&self) -> &Map<K, V> {
        self.0
    }

    fn __place(&self) -> Place {
        Place::Shared
    }
}

/// What the host answers a key operation: what it did, or why it
/// refused.
pub(crate) type Answered<T> = Result<T, keys::Refusal>;

impl Place {
    pub(crate) fn get(self, key: &[u8]) -> Answered<Option<Vec<u8>>> {
        match self {
            Self::Own => keys::get(key),
            Self::Shared => shared::get(key),
        }
    }

    pub(crate) fn put(self, key: &[u8], value: &[u8]) -> Answered<Option<Vec<u8>>> {
        match self {
            Self::Own => keys::put(key, value),
            Self::Shared => shared::put(key, value),
        }
    }

    pub(crate) fn take(self, key: &[u8]) -> Answered<Option<Vec<u8>>> {
        match self {
            Self::Own => keys::take(key),
            Self::Shared => shared::take(key),
        }
    }

    pub(crate) fn add(self, key: &[u8], by: i64) -> Answered<i64> {
        match self {
            // The host reads the bits back as signed.
            Self::Own => keys::add(key, by.cast_unsigned()),
            Self::Shared => shared::add(key, by.cast_unsigned()),
        }
    }

    pub(crate) fn entries(
        self,
        start: &[u8],
        end: Option<&[u8]>,
        limit: u32,
    ) -> Answered<Vec<(Vec<u8>, Vec<u8>)>> {
        match self {
            Self::Own => keys::entries(start, end, limit),
            Self::Shared => shared::entries(start, end, limit),
        }
    }

    pub(crate) fn entries_back(
        self,
        start: &[u8],
        end: Option<&[u8]>,
        limit: u32,
    ) -> Answered<Vec<(Vec<u8>, Vec<u8>)>> {
        match self {
            Self::Own => keys::entries_back(start, end, limit),
            Self::Shared => shared::entries_back(start, end, limit),
        }
    }
}
