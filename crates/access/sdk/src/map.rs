//! Maps: a part of a namespace, with the types of its keys and values.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Bound, RangeBounds};

use oleaph_shard::NamespaceId;
use oleaph_storage::{End, Span};

use crate::error::Malformed;
use crate::key::{Key, put_escaped};
use crate::value::Value;

/// Where the keys of a named map end: one past the byte that ends an
/// escaped part, which ends the map's prefix.
const PAST_PREFIX: u8 = 0x02;

/// The keys of a namespace under one prefix, with the types of their keys
/// and values: `Map<UserId, Profile>`.
///
/// A map holds no data. It says where its entries are kept and how to
/// read them, so it is a constant that a program, or a schema's generated
/// code, declares once.
pub struct Map<K, V> {
    namespace: NamespaceId,
    prefix: Vec<u8>,
    types: PhantomData<fn() -> (K, V)>,
}

impl<K, V> fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Map")
            .field("namespace", &self.namespace)
            .field("prefix", &self.prefix)
            .finish()
    }
}

impl<K, V> Clone for Map<K, V> {
    fn clone(&self) -> Self {
        Self {
            namespace: self.namespace,
            prefix: self.prefix.clone(),
            types: PhantomData,
        }
    }
}

impl<K: Key, V: Value> Map<K, V> {
    /// The map `name` of `namespace`: its keys are kept after the name,
    /// encoded as a key part, so no two names' maps share a key.
    #[must_use]
    pub fn named(namespace: NamespaceId, name: &str) -> Self {
        let mut prefix = Vec::new();
        put_escaped(name.as_bytes(), &mut prefix);
        Self {
            namespace,
            prefix,
            types: PhantomData,
        }
    }

    /// Every key of `namespace`, under no prefix: with [`Raw`](crate::Raw)
    /// keys, what Redis commands on the namespace see.
    #[must_use]
    pub const fn whole(namespace: NamespaceId) -> Self {
        Self {
            namespace,
            prefix: Vec::new(),
            types: PhantomData,
        }
    }

    /// The namespace it lies in.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The bytes `key` is kept under.
    pub(crate) fn key(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.prefix.clone();
        key.encode(&mut bytes);
        bytes
    }

    /// The key kept under `bytes`.
    pub(crate) fn read_key(&self, bytes: &[u8]) -> Result<K, Malformed> {
        let encoded = bytes
            .strip_prefix(self.prefix.as_slice())
            .ok_or(Malformed::Outside)?;
        K::decode(encoded)
    }

    /// The bytes the keys in `bounds` are kept in, `None` when no key is.
    pub(crate) fn span(&self, bounds: &impl RangeBounds<K>) -> Option<Span> {
        let start = match bounds.start_bound() {
            Bound::Included(key) => self.key(key),
            Bound::Excluded(key) => self.after(key),
            Bound::Unbounded => self.prefix.clone(),
        };
        let end = match bounds.end_bound() {
            Bound::Included(key) => End::Before(self.after(key)),
            Bound::Excluded(key) => End::Before(self.key(key)),
            Bound::Unbounded => self.past(),
        };
        Span::new(start, end)
    }

    /// The bytes right after `key`'s: no key of the map lies between.
    /// A part is never a prefix of another, and a raw key followed by
    /// a zero byte is the next raw key.
    fn after(&self, key: &K) -> Vec<u8> {
        let mut bytes = self.key(key);
        bytes.push(0);
        bytes
    }

    /// Where the map's keys end: a named map's prefix ends with the byte
    /// that ends an escaped part, so raising it passes every key under the
    /// prefix; a whole map runs to the end of the namespace.
    fn past(&self) -> End {
        let mut past = self.prefix.clone();
        if past.pop().is_some() {
            past.push(PAST_PREFIX);
            End::Before(past)
        } else {
            End::Unbounded
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::NamespaceId;
    use proptest::prelude::*;

    use super::Map;
    use crate::key::Raw;

    fn users() -> Map<u32, String> {
        Map::named(NamespaceId::DEFAULT, "users")
    }

    proptest! {
        #[test]
        fn a_range_holds_the_keys_in_it_and_no_other(
            low: u32, high: u32, key: u32, name in "[a-z\\x00]{0,6}",
        ) {
            let map = users();
            let inside = |span: Option<oleaph_storage::Span>| {
                span.is_some_and(|span| span.contains(&map.key(&key)))
            };
            prop_assert_eq!(inside(map.span(&(low..high))), (low..high).contains(&key));
            prop_assert_eq!(inside(map.span(&(low..=high))), (low..=high).contains(&key));
            prop_assert_eq!(inside(map.span(&(low..))), (low..).contains(&key));
            prop_assert!(inside(map.span(&..)));
            let other: Map<u32, String> = Map::named(NamespaceId::DEFAULT, &name);
            if name != "users" {
                prop_assert!(!map.span(&..).unwrap().contains(&other.key(&key)));
            }
        }

        #[test]
        fn keys_read_back(key: (String, u64)) {
            let map: Map<(String, u64), i64> = Map::named(NamespaceId::DEFAULT, "scores");
            prop_assert_eq!(map.read_key(&map.key(&key)), Ok(key));
        }
    }

    #[test]
    fn a_whole_map_sees_every_key_as_it_is() {
        let map: Map<Raw, Vec<u8>> = Map::whole(NamespaceId::DEFAULT);
        assert_eq!(map.key(&Raw::new("counter/1")), b"counter/1", "unescaped");
        assert!(map.span(&..).unwrap().contains(b"\xff"), "every key");
        assert_eq!(
            map.read_key(b"a\x00b").unwrap(),
            Raw::new(*b"a\x00b"),
            "read as it is"
        );
    }

    #[test]
    fn a_key_outside_the_map_does_not_read() {
        assert_eq!(users().namespace(), NamespaceId::DEFAULT, "its namespace");
        assert!(format!("{:?}", users()).starts_with("Map {"), "debug");
        let other: Map<u32, String> = Map::named(NamespaceId::DEFAULT, "posts");
        assert!(users().read_key(&other.key(&1)).is_err(), "outside");
    }
}
