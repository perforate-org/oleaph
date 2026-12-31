//! The replicas this node holds, and who answers for a key: a replica here,
//! once its shard knows its leader, or another node.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::{Replica, Store};
use oleaph_shard::{ShardId, SpaceId};
use tokio::time::{Sleep, sleep};

/// How long one command waits, over all the shards it needs, for them to
/// elect leaders.
const ELECTION: Duration = Duration::from_secs(20);

/// What is left of a command's [`ELECTION`]. One command waits on one of
/// these: a node cut off from the others knows no leader of any shard, and
/// would otherwise wait as long for each.
pub(crate) type Patience = Pin<Box<Sleep>>;

pub(crate) fn patience() -> Patience {
    Box::pin(sleep(ELECTION))
}

/// Waits until `replica` knows its shard's leader, or `patience` runs out: a
/// command right after a shard starts or splits waits out its election
/// rather than failing.
pub(crate) async fn elected(replica: &Replica, patience: &mut Patience) {
    tokio::select! {
        _ = replica.led() => {}
        () = patience => {}
    }
}

/// The replicas of `store` that hold a state, by shard.
pub(crate) fn held(store: &Store) -> impl Iterator<Item = Arc<Replica>> {
    store
        .replicas()
        .into_iter()
        .filter(|replica| replica.is_initialized())
}

/// The replica of the shard of `space` that holds `key`, if this node
/// holds one.
pub(crate) fn held_in(store: &Store, space: SpaceId, key: &[u8]) -> Option<Arc<Replica>> {
    held(store).find(|replica| {
        let shard = replica.shard();
        replica.shard_id() != ShardId::META && shard.space() == space && shard.keys().contains(key)
    })
}

/// This node's replica of the meta shard, once it knows its leader as
/// [`elected`] waits for.
pub(crate) async fn meta(store: &Store) -> Option<Arc<Replica>> {
    meta_within(store, &mut patience()).await
}

/// As [`meta`], within `patience`.
pub(crate) async fn meta_within(store: &Store, patience: &mut Patience) -> Option<Arc<Replica>> {
    let meta = store.inbox().replica(ShardId::META)?;
    elected(&meta, patience).await;
    Some(meta)
}

/// Who answers for the shard that holds a key.
pub(crate) enum Holder {
    /// This replica, which leads it.
    Here(Arc<Replica>),
    /// Another node, for a shard of this space.
    Elsewhere(SpaceId),
}

/// Who answers for the shard of `space` that holds `key`, as this node
/// knows within `patience`. A node of no cluster knows of nobody.
pub(crate) async fn answers(
    store: &Store,
    space: SpaceId,
    key: &[u8],
    patience: &mut Patience,
) -> Option<Holder> {
    let _member = held(store).next()?;
    while let Some(replica) = held_in(store, space, key) {
        elected(&replica, patience).await;
        // One that follows would refuse.
        if replica.duty() != Duty::Mine {
            break;
        }
        // A replica that just started may not have applied yet that its
        // shard split, and still claim the keys of the other half: a read
        // waits until it has. A shard only ever gives keys away, so this ends.
        let current = replica.read(|_state| ()).await;
        // It lost the lead since, as in elections that follow each other
        // closely: whoever wins the next one answers.
        if let Err(oleaph_consensus::Error::NotLeader { .. }) = current {
            continue;
        }
        if current.is_err() || replica.shard().keys().contains(key) {
            return Some(Holder::Here(replica));
        }
    }
    Some(Holder::Elsewhere(space))
}
