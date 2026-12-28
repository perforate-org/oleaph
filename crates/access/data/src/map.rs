//! Maps: the keys under one prefix, with the types of their keys and
//! values.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Bound, RangeBounds};

use crate::error::Malformed;
use crate::key::{Key, put_escaped};
use crate::value::Value;

/// The first byte of the keys of a plot, within an app's area: the
/// storage keeps every key from there through the plot key's end on one
/// shard (`oleaph_storage::group::PLOT`).
const PLOT: u8 = 0xFF;

/// The keys under one prefix, with the types of their keys and values:
/// `Map<UserId, Profile>`.
///
/// A map holds no data. It says where its entries are kept and how to
/// read them, so it is a constant that a program, or a schema's generated
/// code, declares once.
pub struct Map<K, V> {
    prefix: Vec<u8>,
    types: PhantomData<fn() -> (K, V)>,
}

impl<K, V> fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Map").field("prefix", &self.prefix).finish()
    }
}

impl<K, V> Clone for Map<K, V> {
    fn clone(&self) -> Self {
        Self {
            prefix: self.prefix.clone(),
            types: PhantomData,
        }
    }
}

impl<K: Key, V: Value> Map<K, V> {
    /// The map `name`: its keys are kept after the name, encoded as a key
    /// part, so no two names' maps share a key.
    #[must_use]
    pub fn named(name: &str) -> Self {
        let mut prefix = Vec::new();
        put_escaped(name.as_bytes(), &mut prefix);
        Self {
            prefix,
            types: PhantomData,
        }
    }

    /// The keys that begin with `prefix`, for what lays out keys of its own.
    /// It ends with a byte that can be raised, and no key of another map
    /// begins with it.
    #[must_use]
    pub const fn under(prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            types: PhantomData,
        }
    }

    /// Every key, under no prefix: with [`Raw`](crate::Raw) keys, what
    /// Redis commands see.
    #[must_use]
    pub const fn whole() -> Self {
        Self {
            prefix: Vec::new(),
            types: PhantomData,
        }
    }

    /// The part of the map in the plot `plot`: its keys lie next to the
    /// other keys of the plot, which a space never splits between
    /// shards. A call that reaches one plot runs on one shard, however far
    /// the app's keys spread.
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        let mut key = Vec::new();
        plot.encode(&mut key);
        let mut prefix = vec![PLOT];
        put_escaped(&key, &mut prefix);
        prefix.extend_from_slice(&self.prefix);
        Self {
            prefix,
            types: PhantomData,
        }
    }

    /// The bytes every key of the map begins with: what a procedure that
    /// reaches the map declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    /// The bytes `key` is kept under.
    #[must_use]
    pub fn key(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.prefix.clone();
        key.encode(&mut bytes);
        bytes
    }

    /// The key kept under `bytes`.
    ///
    /// # Errors
    ///
    /// [`Malformed::Outside`] when they do not begin with the map's
    /// prefix, and as [`Key::decode`] when the rest is no key.
    pub fn read_key(&self, bytes: &[u8]) -> Result<K, Malformed> {
        let encoded = bytes
            .strip_prefix(self.prefix.as_slice())
            .ok_or(Malformed::Outside)?;
        K::decode(encoded)
    }

    /// The bytes the keys in `bounds` are kept in, `None` when no key is.
    #[must_use]
    pub fn range(&self, bounds: &impl RangeBounds<K>) -> Option<Range> {
        let start = match bounds.start_bound() {
            Bound::Included(key) => self.key(key),
            Bound::Excluded(key) => self.after(key),
            Bound::Unbounded => self.prefix.clone(),
        };
        let end = match bounds.end_bound() {
            Bound::Included(key) => Some(self.after(key)),
            Bound::Excluded(key) => Some(self.key(key)),
            Bound::Unbounded => past(&self.prefix),
        };
        let empty = end.as_ref().is_some_and(|end| *end <= start);
        (!empty).then_some(Range { start, end })
    }

    /// The bytes right after `key`'s: no key of the map lies between.
    /// A part is never a prefix of another, and a raw key followed by
    /// a zero byte is the next raw key.
    fn after(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.key(key);
        bytes.push(0);
        bytes
    }
}

/// Where the keys that begin with `prefix` end: it raises the last byte, as
/// that of an escaped part's end is, which passes them all; `None` for no
/// prefix, whose keys run past every key.
fn past(prefix: &[u8]) -> Option<Vec<u8>> {
    let (last, before) = prefix.split_last()?;
    let mut past = before.to_vec();
    past.push(last.checked_add(1)?);
    Some(past)
}

/// Keys from a first one up to an end, which is not among them, or past
/// every key: never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    start: Vec<u8>,
    end: Option<Vec<u8>>,
}

impl Range {
    /// Every key that begins with `prefix`, which ends with a byte that
    /// can be raised, or is empty.
    pub(crate) fn under(prefix: Vec<u8>) -> Self {
        Self {
            end: past(&prefix),
            start: prefix,
        }
    }

    /// The first key.
    #[must_use]
    pub fn start(&self) -> &[u8] {
        &self.start
    }

    /// Just past the last key, or `None` past every key.
    #[must_use]
    pub fn end(&self) -> Option<&[u8]> {
        self.end.as_deref()
    }

    /// Whether `key` lies in it.
    #[must_use]
    pub fn contains(&self, key: &[u8]) -> bool {
        key >= self.start.as_slice() && self.end.as_deref().is_none_or(|end| key < end)
    }

    /// Its first key and where it ends.
    #[must_use]
    pub fn into_parts(self) -> (Vec<u8>, Option<Vec<u8>>) {
        (self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Map;
    use crate::key::Raw;

    fn users() -> Map<u32, String> {
        Map::named("users")
    }

    #[test]
    fn a_maps_part_in_a_plot_lies_after_the_plot_key() {
        let cart: Map<u32, String> = Map::named("cart").in_plot(&7_u32);
        assert_eq!(
            cart.key(&1),
            [
                0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 7, 0, 1, // the plot 7
                b'c', b'a', b'r', b't', 0, 1, // the map
                0, 0, 0, 1, // the key
            ]
        );
        let other: Map<u32, String> = Map::named("cart").in_plot(&8_u32);
        assert!(
            cart.range(&..)
                .is_some_and(|range| !range.contains(&other.key(&1)))
        );
    }

    proptest! {
        #[test]
        fn a_range_holds_the_keys_in_it_and_no_other(
            low: u32, high: u32, key: u32, name in "[a-z\\x00]{0,6}",
        ) {
            let map = users();
            let inside = |range: Option<super::Range>| {
                range.is_some_and(|range| range.contains(&map.key(&key)))
            };
            prop_assert_eq!(inside(map.range(&(low..high))), (low..high).contains(&key));
            prop_assert_eq!(inside(map.range(&(low..=high))), (low..=high).contains(&key));
            prop_assert_eq!(inside(map.range(&(low..))), (low..).contains(&key));
            prop_assert!(inside(map.range(&..)));
            let other: Map<u32, String> = Map::named(&name);
            if name != "users" {
                prop_assert!(!map.range(&..).unwrap().contains(&other.key(&key)));
            }
            prop_assert!(map.key(&key).starts_with(map.prefix()));
        }

        #[test]
        fn keys_read_back(key: (String, u64)) {
            let map: Map<(String, u64), i64> = Map::named("scores");
            prop_assert_eq!(map.read_key(&map.key(&key)), Ok(key));
        }
    }

    #[test]
    fn a_whole_map_sees_every_key_as_it_is() {
        let map: Map<Raw, Vec<u8>> = Map::whole();
        assert_eq!(map.key(&Raw::new("counter/1")), b"counter/1", "unescaped");
        let every = map.range(&..).unwrap();
        assert!(every.contains(b"\xff"), "every key");
        assert_eq!(every.clone().into_parts(), (Vec::new(), None));
        assert_eq!((every.start(), every.end()), (b"".as_slice(), None));
        assert_eq!(
            map.read_key(b"a\x00b").unwrap(),
            Raw::new(*b"a\x00b"),
            "read as it is"
        );
    }

    #[test]
    fn a_key_outside_the_map_does_not_read_and_an_empty_range_is_none() {
        assert!(format!("{:?}", users()).starts_with("Map {"), "debug");
        assert_eq!(users().prefix(), b"users\x00\x01", "the name as a part");
        let other: Map<u32, String> = Map::named("posts");
        assert!(users().read_key(&other.key(&1)).is_err(), "outside");
        assert_eq!(users().range(&(5..5)), None);
        let (high, low) = (5, 4);
        assert_eq!(users().range(&(high..=low)), None);
        let one = users().range(&(5..=5)).unwrap();
        assert_eq!(one.start(), users().key(&5).as_slice());
        assert!(one.contains(&users().key(&5)), "its key");
        assert!(!one.contains(&users().after(&5)), "not its end");
        assert_eq!(one.end(), Some(users().after(&5).as_slice()));
    }
}
