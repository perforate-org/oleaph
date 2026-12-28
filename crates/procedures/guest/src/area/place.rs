//! Where a map lies: in the app's area, as a procedure names keys, or
//! outside it, among the keys the space grants the app.

use std::time::Duration;

use oleaph_data::{Key, Map, Range, Value};

use crate::__bindings::oleaph::db::keys::Refusal;
#[cfg(not(any(test, feature = "testing")))]
use crate::__bindings::oleaph::db::{keys, shared};
#[cfg(any(test, feature = "testing"))]
use crate::area::memory::{keys, shared};

/// A map a procedure reads and writes: a [`Map`] lies in its app's
/// area; a [`Shared`] one lies outside it, among the keys the space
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

/// A map that lies outside the app's area, its keys named as they are:
/// the space must grant the app its keys, and a call must declare
/// them.
#[derive(Debug, Clone, Copy)]
pub struct Shared<'map, K, V>(&'map Map<K, V>);

impl<'map, K, V> Shared<'map, K, V> {
    /// `map`, outside the app's area.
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
pub(crate) type Answered<T> = Result<T, Refusal>;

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

    /// Puts each of `entries`, telling nothing of what they held: to expire
    /// after `lives`, or to last.
    pub(crate) fn put_all<'held>(
        self,
        entries: impl IntoIterator<Item = (Vec<u8>, &'held [u8])>,
        lives: Option<Duration>,
    ) -> Answered<()> {
        let mut packed = Vec::new();
        for (key, value) in entries {
            for part in [&key, value] {
                // Wasm's memory holds no more than `u32` counts.
                let len = u32::try_from(part.len()).unwrap_or(u32::MAX);
                packed.extend_from_slice(&len.to_le_bytes());
                packed.extend_from_slice(part);
            }
        }
        let lives = lives.map(millis);
        match self {
            Self::Own => keys::put_packed(&packed, lives),
            Self::Shared => shared::put_packed(&packed, lives),
        }
    }

    pub(crate) fn put_expiring(
        self,
        key: &[u8],
        value: &[u8],
        expires_in: Duration,
    ) -> Answered<Option<Vec<u8>>> {
        let millis = millis(expires_in);
        match self {
            Self::Own => keys::put_expiring(key, value, millis),
            Self::Shared => shared::put_expiring(key, value, millis),
        }
    }

    pub(crate) fn remove_entries(self, range: &Range, limit: u32) -> Answered<u32> {
        match self {
            Self::Own => keys::remove_entries(range.start(), range.end(), limit),
            Self::Shared => shared::remove_entries(range.start(), range.end(), limit),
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

/// `length` in milliseconds, as the host counts it: no shorter than it is,
/// and the longest there is for one that is longer still.
fn millis(length: Duration) -> u64 {
    u64::try_from(length.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::millis;

    #[test]
    fn a_length_is_told_in_whole_milliseconds_and_never_cut_short() {
        for (length, told) in [
            (Duration::ZERO, 0),
            (Duration::from_nanos(1), 1),
            (Duration::from_millis(1), 1),
            (Duration::from_nanos(1_000_001), 2),
            (Duration::from_secs(60), 60_000),
            (Duration::MAX, u64::MAX),
        ] {
            assert_eq!(millis(length), told, "{length:?}");
        }
    }
}
