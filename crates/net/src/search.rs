//! Searches of the indexes a node keeps of its replicas' shards.

use std::fmt;

use oleaph_client::{Hit, Search};
use oleaph_shard::ShardId;

/// What answers a client's searches on this node: the indexes the node
/// keeps of the shards it holds replicas of, outside their histories.
pub trait Searching: Send + Sync + fmt::Debug {
    /// The hits of `search` in the index this node keeps of `shard`,
    /// best first.
    ///
    /// # Errors
    ///
    /// As [`Unsearched`] says.
    fn search(&self, shard: ShardId, search: &Search) -> Result<Vec<Hit>, Unsearched>;
}

/// Why a node found nothing for a search.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsearched {
    /// It keeps no index of the shard: the client hears that it holds no
    /// replica of it.
    Unindexed,
    /// It could not search as asked: why, which the client hears.
    Failed(String),
}
