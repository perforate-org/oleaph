//! The keys the commands act on: one namespace of a cluster, reached as a
//! client reaches it.

use std::future::Future;

use oleaph_client::{Direct, Error, Next, Page, Shards};
use oleaph_shard::NamespaceId;
use oleaph_storage::WriteBatch;

/// The keys of one namespace, as the commands need them. Each method
/// touches one shard where it can.
pub trait Keyspace: Sync {
    /// The value of `key`, as of the newest version its shard applied.
    fn get(&self, key: &[u8]) -> impl Future<Output = Result<Option<Vec<u8>>, Error>> + Send;

    /// The values of `keys`, in their order.
    fn get_all(
        &self,
        keys: &[Vec<u8>],
    ) -> impl Future<Output = Result<Vec<Option<Vec<u8>>>, Error>> + Send;

    /// Applies `batch`, all of it or none.
    fn write(&self, batch: WriteBatch) -> impl Future<Output = Result<(), Error>> + Send;

    /// Changes `key` as `change` says given its value, if no other write
    /// to the key comes between; what `change` answered.
    fn change<T: Send>(
        &self,
        key: &[u8],
        change: impl FnMut(Option<&[u8]>) -> (Next, T) + Send,
    ) -> impl Future<Output = Result<T, Error>> + Send;

    /// The entries from `start` on, a page of them, and where the next
    /// page starts.
    fn page(&self, start: &[u8]) -> impl Future<Output = Result<Page, Error>> + Send;
}

/// A namespace of the shards `S` reaches.
#[derive(Debug)]
pub struct Namespaced<S> {
    shards: S,
    namespace: NamespaceId,
}

impl<S: Shards> Namespaced<S> {
    /// The keys of `namespace` of `shards`.
    #[must_use]
    pub const fn new(shards: S, namespace: NamespaceId) -> Self {
        Self { shards, namespace }
    }

    /// The shards, given back.
    #[must_use]
    pub fn into_shards(self) -> S {
        self.shards
    }

    const fn direct(&self) -> Direct<'_, S> {
        Direct::new(&self.shards)
    }
}

impl<S: Shards> Keyspace for Namespaced<S> {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        self.direct().get(self.namespace, key).await
    }

    async fn get_all(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.direct().get_all(self.namespace, keys).await
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.direct()
            .write(self.namespace, batch)
            .await
            .map(|_version| ())
    }

    async fn change<T: Send>(
        &self,
        key: &[u8],
        change: impl FnMut(Option<&[u8]>) -> (Next, T) + Send,
    ) -> Result<T, Error> {
        self.direct().change(self.namespace, key, change).await
    }

    async fn page(&self, start: &[u8]) -> Result<Page, Error> {
        self.direct().page(self.namespace, start).await
    }
}
