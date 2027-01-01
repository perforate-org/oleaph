//! Writes to maps, gathered to apply as one.

use std::time::Duration;

use oleaph_shard::SpaceId;
use oleaph_storage::{Answer, Bounds, Ends, Lives, Op, Script, When, WriteBatch};

use crate::error::Error;
use crate::map::Map;
use oleaph_data::Key;
use oleaph_data::{Counter, Value};

/// The one space the maps of a batch lie in, or the first two when
/// they lie in more.
#[derive(Debug, Clone, Copy, Default)]
enum Spaces {
    #[default]
    None,
    One(SpaceId),
    Two(SpaceId, SpaceId),
}

impl Spaces {
    /// With `space` among them.
    const fn with(self, space: SpaceId) -> Self {
        match self {
            Self::None => Self::One(space),
            Self::One(one) if one.get() == space.get() => self,
            Self::One(one) => Self::Two(one, space),
            Self::Two(..) => self,
        }
    }

    /// The one space, `None` when there is none.
    const fn one(self) -> Result<Option<SpaceId>, Error> {
        match self {
            Self::None => Ok(None),
            Self::One(one) => Ok(Some(one)),
            Self::Two(one, other) => Err(Error::TwoSpaces(one, other)),
        }
    }
}

/// Puts and removes on maps of one space, applied all or none by
/// [`Db::write`](crate::Db::write): in one round trip when one shard holds
/// their keys, as one transaction across the shards otherwise.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct Batch {
    spaces: Spaces,
    writes: WriteBatch,
}

impl Batch {
    /// A batch that writes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `key` of `map` to `value`, which lasts.
    pub fn put<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        self.put_for(map, key, value, Ends::Never)
    }

    /// Sets `key` of `map` to `value` for as long as `expires_in` from the
    /// moment it is written, by the clock of the database. Then `key` holds
    /// nothing, and the database frees what it took.
    pub fn put_expiring<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        key: &K,
        value: &V,
        expires_in: Duration,
    ) -> Self {
        self.put_for(map, key, value, Ends::After(expires_in))
    }

    fn put_for<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V, ends: Ends) -> Self {
        Self {
            spaces: self.spaces.with(map.space()),
            writes: self.writes.put_for(map.key(key), value.to_bytes(), ends),
        }
    }

    /// Removes `key` of `map`.
    pub fn remove<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Self {
        Self {
            spaces: self.spaces.with(map.space()),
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

    /// Its space and writes, `None` when it writes nothing.
    pub(crate) fn into_parts(self) -> Result<Option<(SpaceId, WriteBatch)>, Error> {
        Ok(self.spaces.one()?.map(|space| (space, self.writes)))
    }
}

/// Writes on maps of one space whose conditions the shard checks as
/// it applies them.
///
/// [`Db::run`](crate::Db::run) applies them all, in order, or, when a
/// condition does not hold, none. One round trip, and nothing comes
/// between the check and the writes; their keys must all lie on one
/// shard.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct Guarded {
    spaces: Spaces,
    script: Script,
}

impl Guarded {
    /// A batch that writes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    fn then(self, space: SpaceId, op: Op) -> Self {
        Self {
            spaces: self.spaces.with(space),
            script: self.script.then(op),
        }
    }

    /// Sets `key` of `map` to `value`, which lasts, whatever it held.
    pub fn put<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        self.put_for(map, key, value, Lives::Ending(Ends::Never))
    }

    /// [`Guarded::put`], of a value that lives for `expires_in`, as
    /// [`Batch::put_expiring`] has it.
    pub fn put_expiring<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        key: &K,
        value: &V,
        expires_in: Duration,
    ) -> Self {
        self.put_for(map, key, value, Lives::Ending(Ends::After(expires_in)))
    }

    /// [`Guarded::put`], of a value that lives as long as the one it
    /// replaces would have, or lasts if there is none.
    pub fn replace<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        self.put_for(map, key, value, Lives::AsBefore)
    }

    /// Sets `key` of `map` to `value` if it holds nothing; otherwise
    /// writes nothing at all, and the batch fails with
    /// [`Failure::Taken`](oleaph_storage::Failure::Taken).
    pub fn insert<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V) -> Self {
        self.refuse(map, key).put(map, key, value)
    }

    /// [`Guarded::insert`], of a value that lives for `expires_in`, as
    /// [`Batch::put_expiring`] has it: a lock that ends by itself.
    pub fn insert_expiring<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        key: &K,
        value: &V,
        expires_in: Duration,
    ) -> Self {
        self.refuse(map, key)
            .put_expiring(map, key, value, expires_in)
    }

    /// Fails the batch if `key` of `map` holds a value.
    fn refuse<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Self {
        self.then(map.space(), Op::Refuse { key: map.key(key) })
    }

    fn put_for<K: Key, V: Value>(self, map: &Map<K, V>, key: &K, value: &V, lives: Lives) -> Self {
        let put = Op::Put {
            key: map.key(key),
            value: value.to_bytes(),
            when: When::Always,
            lives,
        };
        self.then(map.space(), put)
    }

    /// Removes `key` of `map`.
    pub fn remove<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Self {
        let script = self.script.take(map.key(key));
        Self {
            spaces: self.spaces.with(map.space()),
            script,
        }
    }

    /// Adds `by` to the counter `key` of `map` holds, none being zero.
    /// The batch fails when it does not hold an integer, or the sum would
    /// overflow.
    pub fn add<K: Key, C: Counter>(self, map: &Map<K, C>, key: &K, by: i64) -> Self {
        let script = self.script.add(map.key(key), by);
        Self {
            spaces: self.spaces.with(map.space()),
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
            spaces: self.spaces.with(map.space()),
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

    /// Its space and script, `None` when it does nothing.
    pub(crate) fn into_parts(self) -> Result<Option<(SpaceId, Script)>, Error> {
        Ok(self.spaces.one()?.map(|space| (space, self.script)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_data::Value as _;
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Bounds, Ends, Lives, Op, Script, When};

    use super::{Batch, Guarded};
    use crate::error::Error;
    use crate::map::Map;

    #[test]
    fn a_batch_over_two_spaces_does_not_apply() {
        let here: Map<u32, String> = Map::named(SpaceId::DEFAULT, "a");
        let there: Map<u32, String> = Map::named(SpaceId::new(7), "a");
        let batch = Batch::new()
            .put(&here, &1, &"x".to_owned())
            .remove(&there, &2);
        assert!(
            matches!(batch.into_parts(), Err(Error::TwoSpaces(..))),
            "two spaces"
        );
        let guarded = Guarded::new()
            .put(&here, &1, &"x".to_owned())
            .remove(&there, &2);
        assert!(
            matches!(guarded.into_parts(), Err(Error::TwoSpaces(..))),
            "two spaces"
        );
    }

    #[test]
    fn batches_count_their_writes() {
        let map: Map<u32, String> = Map::named(SpaceId::DEFAULT, "a");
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
    fn counters_add_in_one_space() {
        let map: Map<u32, i64> = Map::named(SpaceId::DEFAULT, "a");
        let within = Bounds::new(0, i64::MAX).unwrap();
        let guarded = Guarded::new()
            .add(&map, &1, 5)
            .add_within(&map, &2, -5, within);
        assert_eq!(guarded.len(), 2, "two adds");
        assert!(
            matches!(guarded.into_parts(), Ok(Some((space, _))) if space == SpaceId::DEFAULT),
            "one space"
        );
    }

    #[test]
    fn an_insert_refuses_then_puts() {
        let map: Map<u32, String> = Map::named(SpaceId::DEFAULT, "a");
        let guarded = Guarded::new().insert(&map, &1, &"x".to_owned());
        assert_eq!(guarded.len(), 2, "refuse and put");
        assert!(
            matches!(guarded.into_parts(), Ok(Some((space, _))) if space == SpaceId::DEFAULT),
            "its space"
        );
        assert!(
            matches!(Batch::new().into_parts(), Ok(None)),
            "nothing to write"
        );
    }

    #[test]
    fn each_put_says_how_long_its_value_lives() {
        let map: Map<u32, String> = Map::named(SpaceId::DEFAULT, "a");
        let (key, value) = (1, "x".to_owned());
        let brief = Duration::from_secs(9);
        let put = |lives| Op::Put {
            key: map.key(&key),
            value: value.to_bytes(),
            when: When::Always,
            lives,
        };
        let ending = || put(Lives::Ending(Ends::After(brief)));
        let refuse = Op::Refuse { key: map.key(&key) };
        for (guarded, script) in [
            (
                Guarded::new().put_expiring(&map, &key, &value, brief),
                Script::new().then(ending()),
            ),
            (
                Guarded::new().replace(&map, &key, &value),
                Script::new().then(put(Lives::AsBefore)),
            ),
            (
                Guarded::new().insert_expiring(&map, &key, &value, brief),
                Script::new().then(refuse).then(ending()),
            ),
        ] {
            assert_eq!(guarded.script, script);
        }
    }
}
