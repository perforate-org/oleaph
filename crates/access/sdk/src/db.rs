//! Typed reads and writes through the client.

use std::ops::RangeBounds;

use oleaph_client::{Direct, Next, Shards};

use crate::batch::{Batch, Guarded};
use crate::error::{Error, Malformed};
use crate::key::Key;
use crate::map::Map;
use crate::value::Value;

/// Typed reads and writes of [`Map`]s, through shards a client reaches.
/// Each method says how many round trips it takes.
#[derive(Debug)]
pub struct Db<'shards, S> {
    direct: Direct<'shards, S>,
}

impl<S> Clone for Db<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Db<'_, S> {}

/// What [`Db::change`] does to a value, given the one it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change<V> {
    /// Leaves it as it is.
    Keep,
    /// Gives it this value.
    Put(V),
    /// Removes it.
    Remove,
}

impl<'shards, S: Shards> Db<'shards, S> {
    /// Reads and writes on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self {
            direct: Direct::new(shards),
        }
    }

    /// The value `key` of `map` holds: one round trip.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::get`], and [`Error::Malformed`]
    /// when what it holds is no `V`.
    pub async fn get<K: Key, V: Value>(self, map: &Map<K, V>, key: &K) -> Result<Option<V>, Error> {
        let held = self.direct.get(map.namespace(), &map.key(key)).await?;
        Ok(held.map(V::from_bytes).transpose()?)
    }

    /// The values `keys` of `map` hold, in their order: one round trip to
    /// each shard they lie on, read at one version of it.
    ///
    /// # Errors
    ///
    /// As [`Db::get`].
    pub async fn get_all<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        keys: &[K],
    ) -> Result<Vec<Option<V>>, Error> {
        let encoded: Vec<Vec<u8>> = keys.iter().map(|key| map.key(key)).collect();
        let held = self.direct.get_all(map.namespace(), &encoded).await?;
        held.into_iter()
            .map(|value| Ok(value.map(V::from_bytes).transpose()?))
            .collect()
    }

    /// The entries of `map` whose keys lie in `keys`, in key order, read
    /// at one version of the shard that holds them: one round trip. When
    /// they lie on several shards, one round trip to each, a page at a
    /// time, each page at a version of its own shard.
    ///
    /// # Errors
    ///
    /// As [`Db::get`].
    pub async fn range<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        keys: impl RangeBounds<K>,
    ) -> Result<Vec<(K, V)>, Error> {
        let Some(span) = map.span(&keys) else {
            return Ok(Vec::new());
        };
        let entries = match self.direct.range(map.namespace(), &span).await {
            Ok(entries) => entries,
            Err(oleaph_client::Error::Misrouted(_)) => self.pages(map, &span).await?,
            Err(error) => return Err(error.into()),
        };
        entries
            .into_iter()
            .map(|(key, value)| Ok((map.read_key(&key)?, V::from_bytes(value)?)))
            .collect()
    }

    /// The entries of `span`, page by page from its start.
    async fn pages<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        span: &oleaph_storage::Span,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Error> {
        let mut entries = Vec::new();
        let mut start = span.start().to_vec();
        loop {
            let (page, next) = self
                .direct
                .page(map.namespace(), &start)
                .await?
                .into_parts();
            // Pages run in key order from inside the span, so a key past
            // its end ends it.
            entries.extend(page.into_iter().filter(|(key, _)| span.contains(key)));
            match next {
                Some(next) if span.contains(&next) => start = next,
                Some(_) | None => return Ok(entries),
            }
        }
    }

    /// Applies `batch`, all of it or none: one round trip when one shard
    /// holds its keys, one transaction across the shards otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::TwoNamespaces`] when its maps lie in two namespaces, and
    /// [`Error::Client`] as [`Direct::write`]: notably
    /// [`oleaph_client::Error::Uncertain`] when it may or may not have
    /// applied.
    pub async fn write(self, batch: Batch) -> Result<(), Error> {
        let Some((namespace, writes)) = batch.into_parts()? else {
            return Ok(());
        };
        self.direct.store(namespace, writes).await?;
        Ok(())
    }

    /// Applies `guarded` as its shard applies it, all of it or, when a
    /// condition does not hold, none: one round trip.
    ///
    /// # Errors
    ///
    /// [`Error::TwoNamespaces`] when its maps lie in two namespaces, and
    /// [`Error::Client`] as [`Direct::run`]: with
    /// [`oleaph_storage::Abort::Failed`] when a condition did not hold,
    /// and [`oleaph_client::Error::Scattered`] when its keys lie on
    /// several shards.
    pub async fn run(self, guarded: Guarded) -> Result<(), Error> {
        let Some((namespace, script)) = guarded.into_parts()? else {
            return Ok(());
        };
        let _answers = self.direct.run(namespace, script).await?;
        Ok(())
    }

    /// Reads `key` of `map`, lets `decide` say what to do with its value,
    /// and does it unless another write to the key came between; then
    /// tries again on the new value. What `decide` answered on the try
    /// that stood.
    ///
    /// Two round trips a try: one to read, one to write. A decision the
    /// shard can make itself, as adding to a counter within bounds or
    /// writing only an absent key, takes one as a [`Guarded`] batch.
    /// `decide` may run several times, so it should depend on its input
    /// alone.
    ///
    /// # Errors
    ///
    /// As [`Db::get`], and [`oleaph_client::Error::Contended`] when other
    /// writes came first every time.
    pub async fn change<K: Key, V: Value, T: Send>(
        self,
        map: &Map<K, V>,
        key: &K,
        mut decide: impl FnMut(Option<V>) -> (Change<V>, T) + Send,
    ) -> Result<T, Error> {
        let decided = self
            .direct
            .change(map.namespace(), &map.key(key), |held| {
                let read: Result<Option<V>, Malformed> =
                    held.map(|bytes| V::from_bytes(bytes.to_vec())).transpose();
                match read {
                    Ok(value) => {
                        let (change, answer) = decide(value);
                        let next = match change {
                            Change::Keep => Next::Keep,
                            Change::Put(new) => Next::Put(new.to_bytes()),
                            Change::Remove => Next::Delete,
                        };
                        (next, Ok(answer))
                    }
                    Err(malformed) => (Next::Keep, Err(malformed)),
                }
            })
            .await?;
        Ok(decided?)
    }
}
