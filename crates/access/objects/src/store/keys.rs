//! A namespace's keys, reached through a client, as a catalog's store.

use oleaph_client::{Chunk, ChunkName, Direct, Error, Shards, Snapshot};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Abort, End, Failure, Op, Script, Span, When as Writing};

use crate::store::{Failed, Found, Put, Store, When};

/// The keys of one namespace that a client reaches.
#[derive(Debug)]
pub struct Keys<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
    scans: Scans,
}

/// How new what a scan finds is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scans {
    /// The newest that who answers has. A few members of a Byzantine fault
    /// tolerant shard that are behind, and one that lies, may tell of what was
    /// long ago.
    Newest,
    /// All that was there when the scan began.
    Current,
}

impl<'shards, S: Shards> Keys<'shards, S> {
    /// The keys of `namespace` that `shards` reaches.
    #[must_use]
    pub const fn of(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self {
            shards,
            namespace,
            scans: Scans::Newest,
        }
    }

    /// The same, for whoever acts on what a scan does not find: each finds all
    /// that was there when it began. An idle Byzantine fault tolerant shard
    /// makes a height for it.
    #[must_use]
    pub const fn current(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self {
            shards,
            namespace,
            scans: Scans::Current,
        }
    }

    const fn direct(&self) -> Direct<'shards, S> {
        Direct::new(self.shards)
    }
}

impl<S: Shards + Sync> Store for Keys<'_, S> {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        self.direct()
            .get(self.namespace, key)
            .await
            .map_err(|error| failed(&error))
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        if self.scans == Scans::Current {
            let most = u32::try_from(most).unwrap_or(u32::MAX);
            let Some(span) = Span::new(start, End::Before(end.to_vec())) else {
                return Ok(Found::new());
            };
            let now = Snapshot::now(self.shards, self.namespace);
            let found = now.entries(span, most).await;
            return found.map_err(|error| failed(&error));
        }
        let mut found = Found::new();
        let mut from = start.to_vec();
        while found.len() < most && from.as_slice() < end {
            let page = self.direct().page(self.namespace, &from).await;
            let (entries, next) = page.map_err(|error| failed(&error))?.into_parts();
            let room = most.saturating_sub(found.len());
            found.extend(
                entries
                    .into_iter()
                    .take_while(|(key, _)| key.as_slice() < end)
                    .take(room),
            );
            match next {
                Some(next) if next > from => from = next,
                Some(_) | None => break,
            }
        }
        Ok(found)
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        let script = match when {
            When::Always => Script::default(),
            When::Absent => Script::default().then(Op::Refuse { key: key.clone() }),
        };
        let script = script.put(key, value, Writing::Always);
        match self.direct().run(self.namespace, script).await {
            Ok(_answers) => Ok(Put::Stored),
            Err(Error::Refused(Abort::Failed(Failure::Taken(_)))) => Ok(Put::Present),
            Err(error) => Err(failed(&error)),
        }
    }

    async fn hold(&self, key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        let _name = self
            .direct()
            .hold(self.namespace, key, chunk)
            .await
            .map_err(|error| failed(&error))?;
        Ok(())
    }

    async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        self.direct()
            .chunk(self.namespace, Some(key), name)
            .await
            .map_err(|error| failed(&error))
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        let script = Script::default().take(key);
        let _answers = self
            .direct()
            .run(self.namespace, script)
            .await
            .map_err(|error| failed(&error))?;
        Ok(())
    }
}

/// The failure that `error` of the client is.
fn failed(error: &Error) -> Failed {
    Failed::new(error.to_string())
}
