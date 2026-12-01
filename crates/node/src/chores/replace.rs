//! Replacing a member that clearly stopped.
//!
//! Each member of a shard that follows a registry looks, now and then, at
//! the turns its decided blocks record, and when a member missed its last
//! turns while the others kept theirs, reads from the registry whom to
//! seat in its place and endorses the change through the shard's blocks.
//! Once a quorum of the committee endorsed it so, the committee decides
//! it.
//!
//! Every member that decided alike and read the same version of the
//! registry endorses the same change. One that read another version may
//! endorse another for a while; it endorses anew on a later round, and
//! only its latest endorsement counts.

use std::time::Duration;

use oleaph_bft::{Change, Entries, Listed};
use oleaph_client::Client;
use oleaph_consensus::Replicated as _;
use oleaph_meta::global::{Refusal, Standby};
use oleaph_net::{BftReplica, Quic, Store, Wall};
use oleaph_shard::ShardId;

use crate::charter::Committees;
use crate::chores::follow::client;

/// How often the node looks for members to replace.
pub const EVERY: Duration = Duration::from_secs(10);

/// Why a member did not endorse the replacement of another.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unreplaced {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The node is no member of the shard's committee.
    #[error("this node is no member of {0}'s committee")]
    Stranger(ShardId),
    /// The shard's terms follow no registry.
    #[error("{0} follows no registry")]
    Unfollowing(ShardId),
    /// No member of the registry reached proved its keys.
    #[error("no member of {registry} proves whom to seat in {shard}")]
    Unread {
        /// The shard.
        shard: ShardId,
        /// The registry it follows.
        registry: ShardId,
    },
    /// The registry's keys do not read.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The shard did not take the endorsement.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has this node's replica of `shard` endorse the replacement of a member
/// that clearly stopped, and returns the change it endorsed.
///
/// It endorses, through the shard's blocks, the change that seats a
/// standby node in the member's place, if a member stopped and a node
/// fits, unless it endorsed that change already. It reads the registry
/// the shard follows from this node's replica of it, if it keeps one, or
/// else from the registry's members, which it reaches through `quic` as
/// `store` knows them.
///
/// # Errors
///
/// [`Unreplaced`].
pub async fn replace(
    store: &Store,
    committees: &Committees,
    quic: &Quic,
    shard: ShardId,
) -> Result<Option<Change>, Unreplaced> {
    let client = client(store, quic);
    let replica = committees.get(&shard).ok_or(Unreplaced::NoReplica(shard))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unreplaced::Stranger(shard));
    }
    let (registry, _version) = replica
        .terms()
        .following()
        .ok_or(Unreplaced::Unfollowing(shard))?;
    let unread = Unreplaced::Unread { shard, registry };
    let entries = read(committees, &client, replica, registry)
        .await
        .ok_or(unread)?;
    let standby = Standby::new(entries);
    let Some(change) = standby.change(shard, replica.epoch(), &replica.tracks())? else {
        return Ok(None);
    };
    if replica.seconded(&change) {
        return Ok(None);
    }
    replica.second(change.clone()).await?;
    Ok(Some(change))
}

/// The keys of `registry` that say whom to seat in a member's place, as
/// proofs that its committee, as `replica`'s terms believe it, certified
/// show them: from this node's own replica of the registry, if it keeps
/// one whose proofs check, or else from a member of that committee.
async fn read(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    replica: &BftReplica,
    registry: ShardId,
) -> Option<Entries> {
    let spans = Standby::spans();
    let terms = replica.terms();
    let vouchers = terms.believes(registry)?;
    let open = |listed: &Listed| listed.entries(registry, vouchers, &spans).ok();
    if let Some(entries) = committees
        .get(&registry)
        .and_then(|source| source.listed(&spans))
        .as_ref()
        .and_then(open)
    {
        return Some(entries);
    }
    let members = vouchers.committee().members();
    let listed = client
        .listed(registry, members, spans.clone(), |listed| {
            open(listed).is_some()
        })
        .await?;
    open(&listed)
}
