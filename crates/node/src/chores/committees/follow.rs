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

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_bft::Listed;
use oleaph_shard::ShardId;

use super::record::went_on;
use crate::charter::Committees;
use crate::{Net, client, listed};

/// How often the node asks whether its shards' registries moved on.
pub const EVERY: Duration = Duration::from_secs(10);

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
    if let Some(vouchers) = replica.terms().believes(registry) {
        let at = (vouchers, &BTreeMap::new());
        for succession in went_on(committees, &client(net), registry, at).await {
            // Another member may have offered it.
            let _offered = replica.succeed(&succession).await;
        }
    }
    let takes = |listed: &Listed| replica.listing(listed).is_ok();
    let listed = listed(net, committees, shard, takes)
        .await
        .ok_or(Unfollowed::Current { shard, registry })?;
    Ok((registry, replica.list(&listed).await?))
}
