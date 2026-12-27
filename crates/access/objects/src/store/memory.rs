//! A namespace's keys in memory, for tests.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oleaph_client::{Chunk, ChunkName};
use oleaph_storage::AppName;

use crate::store::{Failed, Found, Put, Store, When};

/// Keys in memory, as a namespace would hold them: its clones hold the same
/// ones.
#[derive(Debug, Default, Clone)]
pub struct Memory(Arc<Mutex<BTreeMap<Vec<u8>, Vec<u8>>>>, Option<AppName>);

impl Memory {
    /// The same keys, as the calls of `app` reach them.
    #[must_use]
    pub fn of_app(&self, app: AppName) -> Self {
        Self(Arc::clone(&self.0), Some(app))
    }

    /// Lets the chunk named `name` go, as a disk that failed does.
    pub fn lose(&self, name: ChunkName) {
        let _lost = self.held().remove(&chunk_key(name));
    }

    pub(crate) fn held(&self) -> MutexGuard<'_, BTreeMap<Vec<u8>, Vec<u8>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        Ok(self.held().get(key).cloned())
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        Ok(self
            .held()
            .range(start.to_vec()..end.to_vec())
            .take(most)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        let mut held = self.held();
        let put = if when == When::Absent && held.contains_key(&key) {
            Put::Present
        } else {
            let _earlier = held.insert(key, value);
            Put::Stored
        };
        drop(held);
        Ok(put)
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        let _earlier = self.held().remove(&key);
        Ok(())
    }

    /// Kept beside the keys, past every key of the catalog, by name.
    async fn hold(&self, _key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        let _earlier = self
            .held()
            .insert(chunk_key(chunk.name()), chunk.as_bytes().to_vec());
        Ok(())
    }

    async fn chunk(&self, _key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        let held = self.held().get(&chunk_key(name)).cloned();
        Ok(held.and_then(Chunk::new))
    }

    fn app(&self) -> Option<&AppName> {
        self.1.as_ref()
    }
}

/// Where [`Memory`] keeps the chunk named `name`.
pub(crate) fn chunk_key(name: ChunkName) -> Vec<u8> {
    [b"\xffchunks/".as_slice(), name.as_bytes()].concat()
}
