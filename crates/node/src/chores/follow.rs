//! Following the registry: a shard whose terms follow one takes, now and
//! then, what its committee lists for the shard.
//!
//! Each member of the shard asks for the proofs on its own: from its own
//! replica of the registry, when the node keeps one, or else from the
//! members of the committee its terms believe for the registry. It offers
//! them only when they list a later version than the terms follow, so
//! members offer nothing while the registry stands still.

use std::time::Duration;

use oleaph_bft::{Directory as _, Listed};
use oleaph_client::Client;
use oleaph_meta::global::Listings;
use oleaph_net::{BftReplica, Quic, Store, Wall};
use oleaph_shard::ShardId;

use crate::charter::Committees;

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

/// Has each of `committees`, this node's replicas, that follows a
/// registry take what the registry lists of a later version, asking the
/// registry's members through `quic`.
pub async fn follow(store: &Store, committees: &Committees, quic: &Quic) {
    let client = client(store, quic);
    for shard in committees.keys() {
        // A shard that did not follow tries again on the next round.
        drop(one(committees, &client, *shard).await);
    }
}

/// Has this node's replica of `shard` take a later version of what its
/// registry lists: the registry, and the version the shard then follows.
///
/// The replica is among `committees`, and the registry's members are
/// asked through `client`.
///
/// # Errors
///
/// [`Unfollowed`].
pub async fn one(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    shard: ShardId,
) -> Result<(ShardId, u64), Unfollowed> {
    let replica = committees.get(&shard).ok_or(Unfollowed::NoReplica(shard))?;
    let (registry, _version) = replica
        .terms()
        .following()
        .ok_or(Unfollowed::Unfollowing(shard))?;
    let listed = listed(committees, client, replica, shard, registry)
        .await
        .ok_or(Unfollowed::Current { shard, registry })?;
    Ok((registry, replica.list(&listed).await?))
}

/// A client that reaches the nodes `store` knows of through `quic`.
#[must_use]
pub fn client(store: &Store, quic: &Quic) -> Client<Quic, Wall> {
    // It starts no transaction, so its ids need no origin.
    Client::new(
        quic.clone(),
        Wall::default(),
        store.inbox().memberships().nodes(),
        0,
    )
}

/// Proofs of what `registry` lists for `shard` that `replica` would
/// take: from this node's own replica of the registry, if it keeps one
/// that proves a later version, or else from a member of the registry's
/// committee that `replica`'s terms believe.
async fn listed(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    replica: &BftReplica,
    shard: ShardId,
    registry: ShardId,
) -> Option<Listed> {
    let spans = Listings::new().spans(shard);
    let takes = |listed: &Listed| replica.listing(listed).is_ok();
    let own = committees
        .get(&registry)
        .and_then(|source| source.listed(&spans))
        .filter(takes);
    if own.is_some() {
        return own;
    }
    let terms = replica.terms();
    let members = terms.believes(registry)?.committee().members();
    client.listed(registry, members, spans, takes).await
}
