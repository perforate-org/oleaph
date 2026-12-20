//! The chunks a node keeps beside its replicas' shards, outside their
//! histories.

use std::fmt;
use std::io;

use oleaph_client::{Chunk, ChunkName};
use oleaph_shard::NamespaceId;

/// What keeps the chunks clients hand this node for the shards it holds
/// replicas of: by namespace, as a namespace's shards share its chunks.
pub trait Holding: Send + Sync + fmt::Debug {
    /// Keeps `chunk` of `namespace` durably, once and for all: when it
    /// returns, a crash does not lose it.
    ///
    /// # Errors
    ///
    /// When it could not.
    fn hold(&self, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()>;

    /// The chunk of `namespace` named `name`, if it keeps one.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    fn chunk(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<Chunk>>;
}
