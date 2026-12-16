//! Maps: a part of a namespace, with the types of its keys and values.

use std::fmt;
use std::ops::RangeBounds;

use oleaph_data::{Key, Malformed, Value};
use oleaph_shard::NamespaceId;
use oleaph_storage::{End, Span};

/// The keys of a namespace under one prefix, with the types of their keys
/// and values: `Map<UserId, Profile>`, laid out as
/// [`oleaph_data::Map`] says.
///
/// A map holds no data. It says where its entries are kept and how to
/// read them, so it is a constant that a program, or a schema's generated
/// code, declares once.
pub struct Map<K, V> {
    namespace: NamespaceId,
    layout: oleaph_data::Map<K, V>,
}

impl<K, V> fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Map")
            .field("namespace", &self.namespace)
            .field("layout", &self.layout)
            .finish()
    }
}

impl<K, V> Clone for Map<K, V> {
    fn clone(&self) -> Self {
        Self {
            namespace: self.namespace,
            layout: self.layout.clone(),
        }
    }
}

impl<K: Key, V: Value> Map<K, V> {
    /// The map `name` of `namespace`: its keys are kept after the name,
    /// encoded as a key part, so no two names' maps share a key.
    #[must_use]
    pub fn named(namespace: NamespaceId, name: &str) -> Self {
        Self {
            namespace,
            layout: oleaph_data::Map::named(name),
        }
    }

    /// Every key of `namespace`, under no prefix: with [`Raw`](crate::Raw)
    /// keys, what Redis commands on the namespace see.
    #[must_use]
    pub const fn whole(namespace: NamespaceId) -> Self {
        Self {
            namespace,
            layout: oleaph_data::Map::whole(),
        }
    }

    /// The namespace it lies in.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// How its keys lie, wherever it is read: a procedure that reaches
    /// the map uses the same.
    #[must_use]
    pub const fn layout(&self) -> &oleaph_data::Map<K, V> {
        &self.layout
    }

    /// The bytes `key` is kept under.
    pub(crate) fn key(&self, key: &K) -> Vec<u8> {
        self.layout.key(key)
    }

    /// The key kept under `bytes`.
    pub(crate) fn read_key(&self, bytes: &[u8]) -> Result<K, Malformed> {
        self.layout.read_key(bytes)
    }

    /// The bytes the keys in `bounds` are kept in, `None` when no key is.
    pub(crate) fn span(&self, bounds: &impl RangeBounds<K>) -> Option<Span> {
        let (start, end) = self.layout.range(bounds)?.into_parts();
        Span::new(start, end.map_or(End::Unbounded, End::Before))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::Raw;
    use oleaph_shard::NamespaceId;
    use proptest::prelude::*;

    use super::Map;

    fn users() -> Map<u32, String> {
        Map::named(NamespaceId::DEFAULT, "users")
    }

    proptest! {
        #[test]
        fn a_span_holds_the_keys_of_the_range_and_no_other(low: u32, high: u32, key: u32) {
            let map = users();
            let inside = |span: Option<oleaph_storage::Span>| {
                span.is_some_and(|span| span.contains(&map.key(&key)))
            };
            prop_assert_eq!(inside(map.span(&(low..high))), (low..high).contains(&key));
            prop_assert_eq!(inside(map.span(&(low..=high))), (low..=high).contains(&key));
            prop_assert!(inside(map.span(&..)));
        }
    }

    #[test]
    fn a_whole_map_spans_every_key() {
        let map: Map<Raw, Vec<u8>> = Map::whole(NamespaceId::DEFAULT);
        assert!(map.span(&..).unwrap().contains(b"\xff"), "every key");
        assert_eq!(map.layout().prefix(), b"", "no prefix");
        assert_eq!(map.read_key(b"a").unwrap(), Raw::new("a"));
    }

    #[test]
    fn a_map_names_its_namespace() {
        assert_eq!(users().namespace(), NamespaceId::DEFAULT, "its namespace");
        assert!(format!("{:?}", users()).starts_with("Map {"), "debug");
    }
}
