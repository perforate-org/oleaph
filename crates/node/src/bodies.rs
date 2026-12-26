//! The bodies of large objects, which lie in chunks beside the shards that
//! name them: finding again those a restored state names.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::ops::Bound;
use std::time::UNIX_EPOCH;

use oleaph_client::{Chunk, ChunkName, Shards, Share};
use oleaph_objects::{Catalog, Depot, Failed, Found, Keys, Marking, Put, Refused, Store, When};
use oleaph_raft::{Backup, Broken, Held};
use oleaph_shard::NamespaceId;
use oleaph_storage::{KvState, KvStateOn, Medium};

/// The folder of a node's directory that keeps the chunks beside its
/// replicas.
pub const CHUNKS: &str = "chunks";

/// Why the bodies a state names do not come back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Uncarried {
    /// The records of the objects cannot be read.
    #[error(transparent)]
    Catalog(#[from] Refused),
    /// The nodes that keep a chunk cannot be asked for it.
    #[error(transparent)]
    Unasked(#[from] Failed),
    /// The archive cannot be read.
    #[error(transparent)]
    Archive(#[from] Broken),
    /// A chunk cannot be read or kept.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Where chunks are to be found.
pub trait Source {
    /// The chunk `name` of `namespace`, which an object whose key is `at` is
    /// of, if it is there.
    fn chunk(
        &self,
        namespace: NamespaceId,
        at: &[u8],
        name: ChunkName,
    ) -> impl Future<Output = Result<Option<Chunk>, Uncarried>> + Send;
}

/// An archive's.
impl Source for Held {
    async fn chunk(
        &self,
        namespace: NamespaceId,
        _at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        Ok(self.get(namespace, name.as_bytes())?.and_then(Chunk::new))
    }
}

/// Those in a directory.
impl Source for Depot {
    async fn chunk(
        &self,
        namespace: NamespaceId,
        _at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        Ok(Self::chunk(self, namespace, name)?)
    }
}

/// None, where there is no source.
impl<T: Source + Sync> Source for Option<T> {
    async fn chunk(
        &self,
        namespace: NamespaceId,
        at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        match self {
            Some(source) => source.chunk(namespace, at, name).await,
            None => Ok(None),
        }
    }
}

/// Those the nodes of a cluster keep, asked through a client.
#[derive(Debug)]
pub struct Asked<S>(S);

impl<S> Asked<S> {
    /// Those `client` reaches.
    pub const fn through(client: S) -> Self {
        Self(client)
    }
}

impl<S: Shards + Sync> Source for Asked<S> {
    async fn chunk(
        &self,
        namespace: NamespaceId,
        at: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Uncarried> {
        Ok(Keys::of(&self.0, namespace).chunk(at, name).await?)
    }
}

/// Keeps in `depot` each chunk that the objects of `backup` lie in and
/// `source` has: how many it does not.
///
/// # Errors
///
/// As [`carried`], with the namespace whose objects or chunks they are.
pub async fn gathered(
    backup: &Backup,
    source: &(impl Source + Sync),
    depot: &Depot,
) -> Result<usize, (NamespaceId, Uncarried)> {
    let mut shards = BTreeMap::<NamespaceId, Vec<&KvState>>::new();
    for state in backup.shards() {
        let namespace = state.shard().namespace();
        shards.entry(namespace).or_default().push(state.kv());
    }
    let mut lost = 0_usize;
    for (namespace, states) in shards {
        let carried = carried((namespace, states), source, (namespace, depot)).await;
        let missed = carried.map_err(|error| (namespace, error))?;
        lost = lost.saturating_add(missed);
    }
    Ok(lost)
}

/// Keeps in `depot`, under the namespace `under`, each chunk that the
/// objects in `states`, the shards of `namespace`, lie in and `source` has:
/// how many it does not.
///
/// # Errors
///
/// When the objects or a chunk cannot be read, or one not kept.
pub async fn carried<M: Medium>(
    (namespace, states): (NamespaceId, Vec<&KvStateOn<M>>),
    source: &(impl Source + Sync),
    (under, depot): (NamespaceId, &Depot),
) -> Result<usize, Uncarried> {
    let catalog = Catalog::new(Still(states));
    let marks = Marking::of(&catalog).mark(UNIX_EPOCH).await?;
    let mut lost = 0_usize;
    for (name, at) in marks.iter() {
        match source.chunk(namespace, at, name).await? {
            Some(chunk) => depot.hold(under, &Share::Whole(chunk))?,
            None => lost = lost.saturating_add(1),
        }
    }
    Ok(lost)
}

/// The keys of the shards of a namespace, which nothing changes.
#[derive(Debug)]
struct Still<'a, M>(Vec<&'a KvStateOn<M>>);

/// The failure that `error` of a medium is.
fn unread(error: &impl ToString) -> Failed {
    Failed::new(error.to_string())
}

impl<M: Medium> Store for Still<'_, M> {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        for shard in &self.0 {
            if let Some(value) = shard.get(key).map_err(|error| unread(&error))? {
                return Ok(Some(value.into_owned()));
            }
        }
        Ok(None)
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        let mut found = Found::new();
        for shard in &self.0 {
            let entries = shard.range(Bound::Included(start), Bound::Excluded(end));
            for entry in entries.take(most) {
                let (key, value) = entry.map_err(|error| unread(&error))?;
                found.push((Cow::into_owned(key), Cow::into_owned(value)));
            }
        }
        found.sort_unstable();
        found.truncate(most);
        Ok(found)
    }

    async fn put(&self, _key: Vec<u8>, _value: Vec<u8>, _when: When) -> Result<Put, Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn delete(&self, _key: Vec<u8>) -> Result<(), Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn hold(&self, _key: &[u8], _chunk: &Chunk) -> Result<(), Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn chunk(&self, _key: &[u8], _name: ChunkName) -> Result<Option<Chunk>, Failed> {
        Ok(None)
    }
}

/// Objects to test with.
#[cfg(test)]
pub(crate) mod shelf {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::UNIX_EPOCH;

    use oleaph_client::{Chunk, ChunkName};
    use oleaph_objects::{BucketName, Catalog, Failed, Found, ObjectKey, Put, Store, Upload, When};
    use oleaph_storage::{Command, KvState, Version, WriteBatch};

    /// The keys of a catalog in memory, and the chunks held beside them.
    #[derive(Debug, Clone, Default)]
    pub(crate) struct Shelf {
        keys: Arc<Mutex<BTreeMap<Vec<u8>, Vec<u8>>>>,
        chunks: Arc<Mutex<BTreeMap<ChunkName, Chunk>>>,
    }

    impl Shelf {
        fn keys(&self) -> MutexGuard<'_, BTreeMap<Vec<u8>, Vec<u8>>> {
            self.keys.lock().unwrap()
        }

        /// The catalog that lies in it.
        pub(crate) fn catalog(&self) -> Catalog<Self> {
            Catalog::new(self.clone())
        }

        /// Puts an object whose body is one chunk of `byte`s, at a key named
        /// after it: the chunk.
        pub(crate) async fn stock(&self, byte: u8) -> Chunk {
            let (catalog, body) = (self.catalog(), vec![byte; 1 << 15]);
            let bucket: BucketName = "notes".parse().unwrap();
            let key: ObjectKey = byte.to_string().parse().unwrap();
            // It may be there.
            drop(catalog.create(&bucket, UNIX_EPOCH).await);
            let upload = Upload::of(body.clone());
            let at = (&bucket, &key);
            let _entry = catalog
                .put(at, upload, When::Always, UNIX_EPOCH)
                .await
                .unwrap();
            Chunk::new(body).unwrap()
        }

        /// Lets `chunk` go.
        pub(crate) fn lose(&self, chunk: &Chunk) {
            let lost = self.chunks.lock().unwrap().remove(&chunk.name());
            assert!(lost.is_some(), "it was there");
        }

        /// A state with its keys.
        pub(crate) fn state(&self) -> KvState {
            let puts = self.keys().clone().into_iter();
            let batch = puts.fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key, value)
            });
            let mut state = KvState::default();
            let _applied = state.apply(Version::new(1), Command::Kv(batch));
            state
        }
    }

    impl Store for Shelf {
        async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
            Ok(self.keys().get(key).cloned())
        }

        async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
            let keys = self.keys().clone();
            let found = keys.range(start.to_vec()..end.to_vec()).take(most);
            Ok(found
                .map(|(at, value)| (at.clone(), value.clone()))
                .collect())
        }

        async fn put(&self, key: Vec<u8>, value: Vec<u8>, _when: When) -> Result<Put, Failed> {
            let _before = self.keys().insert(key, value);
            Ok(Put::Stored)
        }

        async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
            let _before = self.keys().remove(&key);
            Ok(())
        }

        async fn hold(&self, _key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
            let mut chunks = self.chunks.lock().unwrap();
            let _before = chunks.insert(chunk.name(), chunk.clone());
            drop(chunks);
            Ok(())
        }

        async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
            assert!(self.keys().contains_key(key), "the key of an object");
            Ok(self.chunks.lock().unwrap().get(&name).cloned())
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::Chunk;
    use oleaph_objects::{Store as _, When};
    use oleaph_storage::{Command, KvState, Version, WriteBatch};

    use super::Still;

    #[tokio::test]
    async fn the_keys_restored_are_read_and_not_changed() {
        let holding = |key: &str, value: &str| {
            let mut state = KvState::default();
            let put = WriteBatch::new().put(key, value);
            let _applied = state.apply(Version::new(1), Command::Kv(put));
            state
        };
        let (left, right) = (holding("a", "1"), holding("z", "2"));
        let still = Still(vec![&right, &left]);
        assert_eq!(still.get(b"a").await.unwrap(), Some(b"1".to_vec()));
        assert_eq!(still.get(b"z").await.unwrap(), Some(b"2".to_vec()));
        assert_eq!(still.get(b"b").await.unwrap(), None);
        let entry = |key: &[u8], value: &[u8]| (key.to_vec(), value.to_vec());
        let all = still.scan(b"a", b"zz", 2).await.unwrap();
        assert_eq!(all, [entry(b"a", b"1"), entry(b"z", b"2")]);
        assert_eq!(still.scan(b"a", b"z", 2).await.unwrap().len(), 1);
        assert_eq!(still.scan(b"a", b"zz", 1).await.unwrap(), all[..1]);

        let chunk = Chunk::new(b"body".to_vec()).unwrap();
        assert_eq!(still.chunk(b"a", chunk.name()).await.unwrap(), None);
        assert!(still.hold(b"a", &chunk).await.is_err());
        assert!(still.delete(b"a".to_vec()).await.is_err());
        let put = still.put(b"b".to_vec(), Vec::new(), When::Always);
        assert!(put.await.is_err());
    }
}
