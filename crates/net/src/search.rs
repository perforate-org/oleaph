//! Searches of the indexes a node keeps of its replicas' shards.

use std::fmt;

use oleaph_client::{Hit, Search};
use oleaph_shard::ShardId;

/// What answers a client's searches on this node: the indexes the node
/// keeps of the shards it holds replicas of, outside their histories.
pub trait Searching: Send + Sync + fmt::Debug {
    /// The hits of `search` in the index this node keeps of `shard`,
    /// best first, or `None` when it keeps none.
    fn search(&self, shard: ShardId, search: &Search) -> Option<Vec<Hit>>;
}
