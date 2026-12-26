//! Where a catalog lies: a namespace's keys, and the chunks held beside its
//! shards.

use std::future::Future;

use oleaph_client::{Chunk, ChunkName};
use oleaph_storage::AppName;

pub(crate) mod keys;
#[cfg(any(test, feature = "memory"))]
pub(crate) mod memory;

/// The most keys that a scan asks a [`Store`] for at once, when more may follow.
pub(crate) const PAGE: usize = 1000;

/// Why the store under a catalog failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the store failed: {0}")]
pub struct Failed(String);

impl Failed {
    /// A failure that `why` explains.
    #[must_use]
    pub fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }
}

/// When a [`Store`] puts a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum When {
    /// Whatever the key holds.
    Always,
    /// Only when the key holds nothing.
    Absent,
}

/// What a [`Store`] did with a value it was asked to put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Put {
    /// It stored it.
    Stored,
    /// It stored nothing: the key held a value and the put was
    /// [`When::Absent`].
    Present,
}

/// Keys a [`Store`] found, in order, with their values.
pub type Found = Vec<(Vec<u8>, Vec<u8>)>;

/// The keys of a namespace a catalog lies in.
pub trait Store: Send + Sync {
    /// What `key` holds.
    fn get(&self, key: &[u8]) -> impl Future<Output = Result<Option<Vec<u8>>, Failed>> + Send;

    /// The first `most` keys from `start` (included) to `end` (not), in
    /// order, with their values.
    fn scan(
        &self,
        start: &[u8],
        end: &[u8],
        most: usize,
    ) -> impl Future<Output = Result<Found, Failed>> + Send;

    /// Puts `value` at `key`, as `when` says.
    fn put(
        &self,
        key: Vec<u8>,
        value: Vec<u8>,
        when: When,
    ) -> impl Future<Output = Result<Put, Failed>> + Send;

    /// Deletes what `key` holds, if anything.
    fn delete(&self, key: Vec<u8>) -> impl Future<Output = Result<(), Failed>> + Send;

    /// Has `chunk` held beside the shard that holds `key`, once and for
    /// all, outside its history.
    fn hold(&self, key: &[u8], chunk: &Chunk) -> impl Future<Output = Result<(), Failed>> + Send;

    /// The chunk named `name` held beside the shard that holds `key`, if
    /// it is held there.
    fn chunk(
        &self,
        key: &[u8],
        name: ChunkName,
    ) -> impl Future<Output = Result<Option<Chunk>, Failed>> + Send;

    /// The app whose call reaches the keys by it, if an app's call does:
    /// a bucket an app makes is its own, and closed to every other
    /// store. None reaches them from outside the namespace's apps, as an
    /// S3 client does.
    fn app(&self) -> Option<&AppName> {
        None
    }
}
