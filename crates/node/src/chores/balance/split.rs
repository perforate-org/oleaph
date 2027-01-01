//! Splits: by hand from the console, or on their own when a shard this
//! node leads grows past its ceiling of [`Ceilings`].
//!
//! A shard that gets busy splits when the meta shard's leader balances
//! leads and finds a node to take half of it
//! ([`balance`](crate::chores::balance)).
//!
//! A split takes its new shard's id from the meta shard, splits through
//! the shard's leader on this node, and reports both halves to the meta
//! shard, so that clients route by them at once. A split that fails after
//! it took an id leaves the id unused; the meta shard never hands it out
//! again.
//!
//! Only the leader of a shard checks its size, as the leader of a
//! region in `TiKV` does, so one node checks each shard. Its halves are
//! checked again on the next round, once they have leaders of their own.

use std::time::Duration;

use oleaph_consensus::Replicated as _;
use oleaph_meta::{Meta, MetaError, Placement};
use oleaph_net::{Quic, Steer, Steered, Store};
use oleaph_shard::{Halves, ShardId, SpaceId};

use crate::args::Ceilings;

/// How often a node checks the shards it leads.
pub const EVERY: Duration = Duration::from_secs(10);

/// Why a split did not happen, or was not recorded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unsplit {
    /// The node holds no replica of the meta shard to find its leader by.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// No id could be had for the new shard.
    #[error(transparent)]
    Allocate(MetaError),
    /// The shard refused the split, or this node does not lead it.
    #[error(transparent)]
    Split(#[from] oleaph_raft::Error),
    /// The shard split, but the meta shard did not record a half; the next
    /// heartbeat reports it.
    #[error("split, but not recorded: {0}")]
    Unrecorded(MetaError),
    /// The meta shard does not record which shard holds the key: one may
    /// just have split.
    #[error("no shard is recorded to hold the key")]
    Unknown,
    /// No node that holds the shard split it: the last reason.
    #[error("no node split it: {0}")]
    Elsewhere(String),
}

/// Splits `shard` at `at` under an id the meta shard allocates, and
/// reports both halves to it.
///
/// # Errors
///
/// As [`Unsplit`] says.
pub async fn split(
    store: &Store,
    ask: &Quic,
    shard: ShardId,
    at: &[u8],
) -> Result<Halves, Unsplit> {
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Unsplit::NoMeta)?;
    let meta = Meta::new(&meta, ask);
    let right = meta.allocate().await.map_err(Unsplit::Allocate)?;
    let halves = store.split(shard, at, right).await?;
    for half in [halves.left(), halves.right()] {
        // A half whose replica is not open yet is reported by its leader.
        if let Ok(Some(replica)) = store.replica(half.id()) {
            let _reported = meta
                .report(&Placement::of(&replica))
                .await
                .map_err(Unsplit::Unrecorded)?;
        }
    }
    Ok(halves)
}

/// Has the leader of the shard of `space` that holds the key `at`, on
/// another node, split it there, under an id the meta shard allocates.
///
/// Returns the ids of both halves, the new one last. The leader reports them
/// on its next heartbeat.
///
/// # Errors
///
/// As [`Unsplit`] says.
pub async fn elsewhere(
    store: &Store,
    ask: &Quic,
    space: SpaceId,
    at: &[u8],
) -> Result<(ShardId, ShardId), Unsplit> {
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Unsplit::NoMeta)?;
    let meta = Meta::new(&meta, ask);
    let registry = meta.registry().await.map_err(Unsplit::Allocate)?;
    let map = registry.map(space).ok_or(Unsplit::Unknown)?;
    let shard = map.locate(at).id();
    let placement = registry.placement(shard).ok_or(Unsplit::Unknown)?;
    let right = meta.allocate().await.map_err(Unsplit::Allocate)?;
    let steer = Steer::Split(shard, at.to_vec(), right);
    let nodes = store.inbox().memberships().nodes();
    let mut last = "no node that holds it is known".to_owned();
    for node in placement.replicas() {
        let Some(peer) = nodes.get(node) else {
            continue;
        };
        match ask.steer(*node, peer, &steer).await {
            Ok(Steered::Halved) => return Ok((shard, right)),
            Ok(Steered::Failed(why)) => last = why,
            Ok(_) => {}
            Err(error) => last = error.to_string(),
        }
    }
    Err(Unsplit::Elsewhere(last))
}

/// Splits each shard but the meta shard that `store` leads and that grew
/// past its ceiling of `ceilings`, at the key that halves it.
///
/// Returns the splits made; the first failure ends the round.
///
/// # Errors
///
/// As [`split`].
pub async fn grow(store: &Store, ask: &Quic, ceilings: Ceilings) -> Result<Vec<Halves>, Unsplit> {
    let shards = store
        .replicas()
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META);
    let mut made = Vec::new();
    for replica in shards {
        // A replica that does not lead refuses the read: its leader checks.
        let Ok(Ok(Some(at))) = replica.read(|state| ceilings.split_point(state)).await else {
            continue;
        };
        made.push(split(store, ask, replica.shard_id(), &at).await?);
    }
    Ok(made)
}
