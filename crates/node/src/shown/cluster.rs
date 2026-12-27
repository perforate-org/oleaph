//! The cluster, as a node's replica of the meta shard knows it.

use oleaph_meta::Registry;
use oleaph_net::Inbox;
use oleaph_shard::ShardId;
use oleaph_storage::{End, Span};
use serde::Serialize;

/// The cluster, as the node's replica of the meta shard applied it.
#[derive(Debug, Serialize)]
pub(super) struct Cluster {
    spaces: Vec<Named>,
    shards: Vec<Placed>,
}

/// A space of the cluster.
#[derive(Debug, Serialize)]
struct Named {
    id: String,
    name: String,
    assurance: String,
}

/// Where a shard is.
#[derive(Debug, Serialize)]
struct Placed {
    id: String,
    space: String,
    /// The spans of keys it holds, in their order.
    keys: Vec<Stretch>,
    nodes: Vec<String>,
}

/// A span of keys, whose bytes are written as Rust's literals write them.
#[derive(Debug, Serialize)]
struct Stretch {
    from: String,
    /// The first key past it: none if it holds every key from the first on.
    until: Option<String>,
}

impl From<Span> for Stretch {
    fn from(span: Span) -> Self {
        let until = match span.end() {
            End::Before(end) => Some(end.escape_ascii().to_string()),
            End::Unbounded | _ => None,
        };
        Self {
            from: span.start().escape_ascii().to_string(),
            until,
        }
    }
}

impl Cluster {
    /// What the replica of the meta shard that `inbox` reaches knows, if
    /// there is one that holds a state.
    pub(super) fn seen(inbox: &Inbox) -> Option<Self> {
        let meta = inbox.replica(ShardId::META)?;
        let registry = meta.read_local(|state| Registry::read(state.kv())).ok()?;
        let named = registry.spaces().map(|(name, space)| Named {
            id: space.id().get().to_string(),
            name: name.to_string(),
            assurance: space.assurance().to_string(),
        });
        let placed = registry.placements().map(|placement| Placed {
            id: placement.id().get().to_string(),
            space: placement.shard().space().get().to_string(),
            keys: placement.shard().keys().iter().map(Stretch::from).collect(),
            nodes: placement
                .replicas()
                .iter()
                .map(|node| node.get().to_string())
                .collect(),
        });
        Some(Self {
            spaces: named.collect(),
            shards: placed.collect(),
        })
    }
}
