//! Following the registry: a shard whose terms follow one takes, now and
//! then, what its committee lists for the shard.
//!
//! The registry's committee changes too, and then only the new one certifies
//! what the registry lists. So each member first offers the word of the
//! committee its shard believes that another decides after it, one epoch at
//! a time.
//!
//! Each member of the shard asks for the proofs on its own: from its own
//! replica of the registry, when the node keeps one, or else from the
//! members of the committee its terms believe for the registry. It offers
//! them only when they list a later version than the terms follow, so
//! members offer nothing while the registry stands still.
//!
//! While a space moves, its directory and the shard it goes to [look
//! sooner](follow_awaiting): each takes the word of another shard only once
//! it knows that one's committee, by the directory, and nobody writes to the
//! space until then.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_bft::{Listed, Roll};
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::Tenants;
use oleaph_net::BftReplica;
use oleaph_shard::ShardId;
use tokio::time::timeout;

use super::record::went_on;
use crate::charter::Committees;
use crate::{Net, client, listed};

/// How often the node asks whether its shards' registries moved on.
pub const EVERY: Duration = Duration::from_secs(10);

/// How long the node waits for shards to say who decides there now: one that
/// none answers for is asked again on the next round.
const HEEDED: Duration = Duration::from_secs(5);

/// Why a shard did not follow its registry to a later version.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfollowed {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The shard's terms follow no registry.
    #[error("{0} follows no registry")]
    Unfollowing(ShardId),
    /// No member reached proves a later version than the shard follows:
    /// the registry stood still, or has not certified its state yet.
    #[error("no member of {registry} proves a version later than {shard} follows")]
    Current {
        /// The shard.
        shard: ShardId,
        /// The registry it follows.
        registry: ShardId,
    },
    /// The shard did not take the proofs.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has this node's replica of `shard` take a later version of what its
/// registry lists: the registry, and the version the shard then follows.
///
/// The replica is among `committees`, and the registry's members are
/// asked through `net`.
///
/// # Errors
///
/// [`Unfollowed`].
pub async fn follow(
    net: Net<'_>,
    committees: &Committees,
    shard: ShardId,
) -> Result<(ShardId, u64), Unfollowed> {
    let replica = committees.get(&shard).ok_or(Unfollowed::NoReplica(shard))?;
    let (registry, _version) = replica
        .terms()
        .following()
        .ok_or(Unfollowed::Unfollowing(shard))?;
    heed(net, committees, replica).await;
    let takes = |listed: &Listed| replica.listing(listed).is_ok();
    let listed = listed(net, committees, shard, takes)
        .await
        .ok_or(Unfollowed::Current { shard, registry })?;
    Ok((registry, replica.list(&listed).await?))
}

/// Has `replica` believe who decides now in each shard whose own word on that
/// its shard takes ([`Terms::heeded`](oleaph_bft::Terms::heeded)).
///
/// A shard that follows no registry would otherwise take no decision of one
/// whose committee changed, and what a transaction locked would stay so.
pub async fn heed(net: Net<'_>, committees: &Committees, replica: &BftReplica) {
    let terms = replica.terms();
    let client = client(net);
    let (client, peers) = (&client, &BTreeMap::new());
    let each = terms.heeded().map(|(shard, vouchers)| async move {
        for succession in went_on(committees, client, shard, (vouchers, peers)).await {
            // Another member may have offered it.
            let _offered = replica.succeed(&succession).await;
        }
    });
    // Those that did not say so by then are asked on the next round.
    drop(timeout(HEEDED, join_all(each)).await);
}

/// Has each of `shards` that waits for another shard [`follow`] its directory.
///
/// One that a space is on its way to or from waits, and so does a directory
/// that is to learn what came of one. The directory may tell of the other shard
/// only since the space was to move.
pub async fn follow_awaiting(
    net: Net<'_>,
    committees: &Committees,
    shards: impl Iterator<Item = &ShardId>,
) {
    for shard in shards {
        let Some(replica) = committees.get(shard) else {
            continue;
        };
        let read = replica.read(|state| {
            let kv = state.kv();
            let rolls = [Roll::AWAITED, Roll::LEAVING].into_iter();
            let mut moving = rolls.filter_map(|roll| roll.of(kv).ok()).flatten();
            moving.next().is_some()
                || Tenants::pending(kv, 1).is_ok_and(|pending| !pending.is_empty())
        });
        if read.await.unwrap_or(false) {
            // What it did not follow now, it follows when it looks next.
            drop(follow(net, committees, *shard).await);
        }
    }
}
