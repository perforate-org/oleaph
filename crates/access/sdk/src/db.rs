//! Typed reads and writes through the client.

use std::ops::RangeBounds;

use oleaph_client::{Answered, Direct, Hit, Next, Quality, Search, Shards, Watched};
use oleaph_shard::NamespaceId;
use oleaph_storage::Span;

use crate::batch::{Batch, Guarded};
use crate::error::Error;
use crate::graph::Graph;
use crate::map::Map;
use oleaph_data::Key;
use oleaph_data::Malformed;
use oleaph_data::Value;

/// Typed reads and writes of [`Map`]s, through shards a client reaches.
/// Each method says how many round trips it takes.
#[derive(Debug)]
pub struct Db<'shards, S> {
    shards: &'shards S,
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
            shards,
            direct: Direct::new(shards),
        }
    }

    /// The graph of `namespace`, to read and change.
    #[must_use]
    pub const fn graph(self, namespace: NamespaceId) -> Graph<'shards, S> {
        Graph::new(self.shards, namespace)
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

    /// The passages of `namespace` that best match `query`, in words or
    /// in meaning, best first, at most `most` of them (and at most
    /// [`oleaph_client::MOST_HITS`]), ranked as `quality` says: one round
    /// trip to each of its shards. The namespace must be searchable, and
    /// each shard's leader answers from the index its node keeps, which
    /// follows the shard a moment behind; a judged search needs a node
    /// that runs a judge, which need hold none of the namespace's shards.
    ///
    /// # Errors
    ///
    /// [`Error::Client`] as [`Direct::search`].
    pub async fn search(
        self,
        namespace: NamespaceId,
        query: &str,
        most: u16,
        quality: Quality,
    ) -> Result<Vec<Hit>, Error> {
        let search = Search::new(query, most);
        Ok(self.direct.search(namespace, &search, quality).await?)
    }

    /// The answer to `question`, in words, from what `namespace` holds,
    /// as [`Direct::ask`] gives it: the reply of a procedure that answers
    /// it, or the passages a search ranked as `quality` says finds for
    /// it, for the caller to read the answer from.
    ///
    /// # Errors
    ///
    /// As [`Db::search`].
    pub async fn ask(
        self,
        namespace: NamespaceId,
        question: &str,
        quality: Quality,
    ) -> Result<Answered, Error> {
        Ok(self.direct.ask(namespace, question, quality).await?)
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
    /// they lie on several shards, one more round trip to each, each
    /// shard's entries at a version of its own.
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
        let entries = self.entries(map.namespace(), span).await?;
        entries
            .into_iter()
            .map(|(key, value)| Ok((map.read_key(&key)?, V::from_bytes(value)?)))
            .collect()
    }

    /// The entries of `span` of `namespace`: one range read on each shard
    /// it lies on, each cut where its shard ends.
    async fn entries(
        self,
        namespace: NamespaceId,
        span: Span,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Error> {
        let mut entries = Vec::new();
        let mut rest = span;
        loop {
            let shard = match self.direct.range(namespace, &rest).await {
                Ok(found) => {
                    entries.extend(found);
                    return Ok(entries);
                }
                Err(oleaph_client::Error::Misrouted(shard)) => shard,
                Err(error) => return Err(error.into()),
            };
            // The span runs past the end of the shard that holds its
            // start: read up to there, then the rest.
            let Some((head, Some(tail))) = shard.keys().head(&rest) else {
                return Err(oleaph_client::Error::Misrouted(shard).into());
            };
            entries.extend(self.direct.range(namespace, &head).await?);
            rest = tail;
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
    /// condition does not hold, none: one round trip. The sums its adds
    /// came to, in order.
    ///
    /// # Errors
    ///
    /// [`Error::TwoNamespaces`] when its maps lie in two namespaces, and
    /// [`Error::Client`] as [`Direct::run`]: with
    /// [`oleaph_storage::Abort::Failed`] when a condition did not hold,
    /// and [`oleaph_client::Error::Scattered`] when its keys lie on
    /// several shards.
    pub async fn run(self, guarded: Guarded) -> Result<Vec<i64>, Error> {
        let Some((namespace, script)) = guarded.into_parts()? else {
            return Ok(Vec::new());
        };
        let answers = self.direct.run(namespace, script.clone()).await?;
        Ok(Guarded::sums(&script, &answers))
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

    /// The value `key` of `map` holds, and the key watched as it was read,
    /// for [`Db::run_while`] to write while that value stands: what
    /// [`Db::change`] does, for a caller that decides in its own time, as
    /// one that asks another service first. One round trip on a crash
    /// fault tolerant namespace, two on another.
    ///
    /// # Errors
    ///
    /// As [`Db::get`].
    pub async fn look<K: Key, V: Value>(
        self,
        map: &Map<K, V>,
        key: &K,
    ) -> Result<(Option<V>, Watched), Error> {
        let (held, watched) = self.direct.look(map.namespace(), &map.key(key)).await?;
        Ok((held.map(V::from_bytes).transpose()?, watched))
    }

    /// [`Db::run`], but only while `watched` stands: while no key it
    /// watches was written since it was looked at ([`Db::look`]). One
    /// round trip.
    ///
    /// # Errors
    ///
    /// As [`Db::run`], and one that [`oleaph_client::Error::is_outdated`]
    /// when `watched` does not stand, to look again after.
    pub async fn run_while(self, guarded: Guarded, watched: Watched) -> Result<(), Error> {
        let Some((namespace, script)) = guarded.into_parts()? else {
            return Ok(());
        };
        let _answers = self.direct.run_watching(namespace, script, watched).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
