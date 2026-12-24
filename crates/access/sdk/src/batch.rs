//! Writes to maps, gathered to apply as one.

use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, Bounds, Op, Script, When, WriteBatch};

use crate::error::Error;
use crate::map::Map;
use oleaph_data::Key;
use oleaph_data::{Counter, Value};

/// The one namespace the maps of a batch lie in, or the first two when
/// they lie in more.
#[derive(Debug, Clone, Copy, Default)]
enum Namespaces {
    #[default]
    None,
    One(NamespaceId),
    Two(NamespaceId, NamespaceId),
}

impl Namespaces {
    /// With `namespace` among them.
    const fn with(self, namespace: NamespaceId) -> Self {
        match self {
            Self::None => Self::One(namespace),
            Self::One(one) if one.get() == namespace.get() => self,
            Self::One(one) => Self::Two(one, namespace),
            Self::Two(..) => self,
        }
    }

    /// The one namespace, `None` when there is none.
    const fn one(self) -> Result<Option<NamespaceId>, Error> {
        match self {
            Self::None => Ok(None),
            Self::One(one) => Ok(Some(one)),
            Self::Two(one, other) => Err(Error::TwoNamespaces(one, other)),
        }
    }
}

/// Puts and removes on maps of one namespace, applied all or none by
/// [`Db::write`](crate::Db::write): in one round trip when one shard holds
/// their keys, as one transaction across the shards otherwise.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct Batch {
    namespaces: Namespaces,
    writes: WriteBatch,
}

impl Batch {
    /// A batch that writes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `key` of `map` to `value`.
    pub fn put<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            writes: self.writes.put(map.key(key), value.to_bytes()),
        }
    }

    /// Removes `key` of `map`.
    pub fn remove<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Self {
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            writes: self.writes.delete(map.key(key)),
        }
    }

    /// How many writes it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.writes.ops().len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.writes.ops().is_empty()
    }

    /// Its namespace and writes, `None` when it writes nothing.
    pub(crate) fn into_parts(self) -> Result<Option<(NamespaceId, WriteBatch)>, Error> {
        Ok(self
            .namespaces
            .one()?
            .map(|namespace| (namespace, self.writes)))
    }
}

/// Writes on maps of one namespace whose conditions the shard checks as
/// it applies them.
///
/// [`Db::run`](crate::Db::run) applies them all, in order, or, when a
/// condition does not hold, none. One round trip, and nothing comes
/// between the check and the writes; their keys must all lie on one
/// shard.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct Guarded {
    namespaces: Namespaces,
    script: Script,
}

impl Guarded {
    /// A batch that writes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    fn then(self, namespace: NamespaceId, op: Op) -> Self {
        Self {
            namespaces: self.namespaces.with(namespace),
            script: self.script.then(op),
        }
    }

    /// Sets `key` of `map` to `value`, whatever it held.
    pub fn put<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        let script = self
            .script
            .put(map.key(key), value.to_bytes(), When::Always);
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            script,
        }
    }

    /// Sets `key` of `map` to `value` if it holds nothing; otherwise
    /// writes nothing at all, and the batch fails with
    /// [`Failure::Taken`](oleaph_storage::Failure::Taken).
    pub fn insert<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        let key = map.key(key);
        self.then(map.namespace(), Op::Refuse { key: key.clone() })
            .put_bytes(key, value.to_bytes())
    }

    fn put_bytes(self, key: Vec<u8>, value: Vec<u8>) -> Self {
        Self {
            namespaces: self.namespaces,
            script: self.script.put(key, value, When::Always),
        }
    }

    /// Removes `key` of `map`.
    pub fn remove<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Self {
        let script = self.script.take(map.key(key));
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            script,
        }
    }

    /// Adds `by` to the counter `key` of `map` holds, none being zero.
    /// The batch fails when it does not hold an integer, or the sum would
    /// overflow.
    pub fn add<K: Key, C: Counter>(self, map: &Map<K, C>, key: &K, by: i64) -> Self {
        let script = self.script.add(map.key(key), by);
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            script,
        }
    }

    /// [`Guarded::add`], failing the batch when the sum would leave
    /// `within`: a balance spent only if it is enough.
    pub fn add_within<K: Key, C: Counter>(
        self,
        map: &Map<K, C>,
        key: &K,
        by: i64,
        within: Bounds,
    ) -> Self {
        let script = self.script.add_within(map.key(key), by, within);
        Self {
            namespaces: self.namespaces.with(map.namespace()),
            script,
        }
    }

    /// How many operations it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.script.ops().len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.script.ops().is_empty()
    }

    /// What its adds came to, in order, when its operations answered
    /// `answers`.
    pub(crate) fn sums(script: &Script, answers: &[Answer]) -> Vec<i64> {
        let answered = script.ops().iter().zip(answers);
        answered
            .filter_map(|(op, answer)| match (op, answer) {
                (Op::Add { .. }, Answer::Integer(sum)) => Some(*sum),
                _ => None,
            })
            .collect()
    }

    /// Its namespace and script, `None` when it does nothing.
    pub(crate) fn into_parts(self) -> Result<Option<(NamespaceId, Script)>, Error> {
        Ok(self
            .namespaces
            .one()?
            .map(|namespace| (namespace, self.script)))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::NamespaceId;
    use oleaph_storage::Bounds;

    use super::{Batch, Guarded};
    use crate::error::Error;
    use crate::map::Map;

    #[test]
    fn a_batch_over_two_namespaces_does_not_apply() {
        let here: Map<u32, String> = Map::named(NamespaceId::DEFAULT, "a");
        let there: Map<u32, String> = Map::named(NamespaceId::new(7), "a");
        let batch = Batch::new()
            .put(&here, &1, &"x".to_owned())
            .remove(&there, &2);
        assert!(
            matches!(batch.into_parts(), Err(Error::TwoNamespaces(..))),
            "two namespaces"
        );
        let guarded = Guarded::new()
            .put(&here, &1, &"x".to_owned())
            .remove(&there, &2);
        assert!(
            matches!(guarded.into_parts(), Err(Error::TwoNamespaces(..))),
            "two namespaces"
        );
    }

    #[test]
    fn batches_count_their_writes() {
        let map: Map<u32, String> = Map::named(NamespaceId::DEFAULT, "a");
        assert!(
            Batch::new().is_empty() && Guarded::new().is_empty(),
            "empty"
        );
        let batch = Batch::new().put(&map, &1, &"x".to_owned()).remove(&map, &2);
        assert_eq!((batch.len(), batch.is_empty()), (2, false), "two writes");
        let guarded = Guarded::new().remove(&map, &2);
        assert_eq!((guarded.len(), guarded.is_empty()), (1, false), "one");
    }

    #[test]
    fn counters_add_in_one_namespace() {
        let map: Map<u32, i64> = Map::named(NamespaceId::DEFAULT, "a");
        let within = Bounds::new(0, i64::MAX).unwrap();
        let guarded = Guarded::new()
            .add(&map, &1, 5)
            .add_within(&map, &2, -5, within);
        assert_eq!(guarded.len(), 2, "two adds");
        assert!(
            matches!(guarded.into_parts(), Ok(Some((namespace, _))) if namespace == NamespaceId::DEFAULT),
            "one namespace"
        );
    }

    #[test]
    fn an_insert_refuses_then_puts() {
        let map: Map<u32, String> = Map::named(NamespaceId::DEFAULT, "a");
        let guarded = Guarded::new().insert(&map, &1, &"x".to_owned());
        assert_eq!(guarded.len(), 2, "refuse and put");
        assert!(
            matches!(guarded.into_parts(), Ok(Some((namespace, _))) if namespace == NamespaceId::DEFAULT),
            "its namespace"
        );
        assert!(
            matches!(Batch::new().into_parts(), Ok(None)),
            "nothing to write"
        );
    }
}
