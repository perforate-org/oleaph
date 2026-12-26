//! What has a node keep chunks of a namespace: a shard of it that the node
//! holds, or that it is to keep pieces, or chunks that it has still.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;

/// What has a node keep chunks of a namespace. When it is another than
/// before, so may be what the node is to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stake {
    /// The shards of it that the node holds, each with every node that does:
    /// they say who keeps which piece of a Byzantine fault tolerant one.
    shards: BTreeMap<ShardId, BTreeSet<NodeId>>,
    /// Which layout says who keeps its pieces: 0 for none, or a namespace
    /// that is not kept in pieces.
    layout: u64,
}

impl Stake {
    /// That of a node that holds `shards`, each with every node that does,
    /// of a namespace whose pieces lie as the layout numbered `layout` says,
    /// or 0 for none.
    #[must_use]
    pub const fn new(shards: BTreeMap<ShardId, BTreeSet<NodeId>>, layout: u64) -> Self {
        Self { shards, layout }
    }

    /// Notes that the node holds `shard`, as each of `holders` does.
    pub(super) fn hold(&mut self, shard: ShardId, holders: BTreeSet<NodeId>) {
        let _new = self.shards.insert(shard, holders);
    }
}
