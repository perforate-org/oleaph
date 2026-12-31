//! What a member endorses through its shard's blocks, as the registry says.
//!
//! A member of a shard that follows a registry endorses the replacement
//! of a member that clearly stopped, and a split of the shard once it
//! grew too large.
//!
//! # Replacing a member
//!
//! Each member of a shard that follows a registry looks, now and then, at
//! the turns its decided blocks record, and when a member missed its last
//! turns while the others kept theirs, reads from the registry whom to
//! seat in its place and endorses the change through the shard's blocks.
//! Once a quorum of the committee endorsed it so, the committee decides
//! it.
//!
//! The members go on under other keys in the epoch after, which each posts
//! through the blocks first. One that lost the key it votes with cannot
//! post any, and goes on under the one it pledged to the registry.
//!
//! # Renewing the keys
//!
//! When the committee has gone on under the same keys for as long as the
//! registry's requirements let it, each member endorses the change to the
//! same members, in the same way. Each tells by its own clock how long ago
//! the epoch began, so that a shard that is given no command renews its
//! keys too.
//!
//! Every member that decided alike and read the same version of the
//! registry endorses the same change. One that read another version may
//! endorse another for a while; it endorses anew on a later round, and
//! the shard keeps a member's last few endorsements.
//!
//! # Splitting the shard
//!
//! Each member looks, now and then, at the shard's state as it decided
//! it, and when the state is above the ceiling the registry's
//! requirements set, endorses a split of the shard's span. Once a quorum
//! of the committee endorsed one split so, a member of the registry's
//! committee registers it, the registry hands out the new shard's id, and
//! the shard splits as it follows the registry.
//!
//! Members that decided up to different blocks would halve the state at
//! different keys, so a member endorses the split the most members
//! endorse already, if any does, and halves the state itself only when
//! none does. A faulty member may so draw the others to a split at a key
//! that halves the state unevenly; the larger half splits again once it
//! is above the ceiling.
//!
//! The members vote in the new shard with keys drawn for it, which each
//! posts through the blocks first. A split may name one that posted none,
//! but then that member has no vote in the new shard until its committee
//! hands over, and the shard stops if one more fails. So the members wait
//! for the keys of all, and split without only a shard that grew a quarter
//! above the ceiling meanwhile, or that an import waits for.

use std::time::Duration;

use oleaph_bft::{Change, Division, Entries, Listed, Reshaping, Tenure};
use oleaph_client::Client;
use oleaph_consensus::Replicated as _;
use oleaph_meta::global::{Refusal, Standby};
use oleaph_net::{BftReplica, Quic, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Span, Window};
use tokio::time::{sleep, timeout};

use crate::charter::Committees;
use crate::{Net, client};

/// How often the node looks for members to replace and shards to split.
pub const EVERY: Duration = Duration::from_secs(10);

/// How long the members have to post their keys for a new shard once one did:
/// those that run post theirs as soon as they apply the first one's.
const POSTING: Duration = Duration::from_secs(5);

/// How often a member that waits for the others' keys looks for them.
const LOOKING: Duration = Duration::from_millis(50);

/// Why a member did not endorse the replacement of another, a split of its
/// shard, or a handover of its keys.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unendorsed {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The node is no member of the shard's committee.
    #[error("this node is no member of {0}'s committee")]
    Stranger(ShardId),
    /// The shard's terms follow no registry, and the shard keeps none
    /// that records it; or, to split, it follows none: it keeps one,
    /// which never splits.
    #[error("{0} follows no registry")]
    Unfollowing(ShardId),
    /// No member of the registry reached proved its keys.
    #[error("no member of {registry} proves what {shard} is to do")]
    Unread {
        /// The shard.
        shard: ShardId,
        /// The registry it follows.
        registry: ShardId,
    },
    /// The registry keeps no such two shards that can hand the span over
    /// as they are.
    #[error("{from} cannot hand that over to {to}")]
    Unhanded {
        /// The shard that holds the span.
        from: ShardId,
        /// The one to take it.
        to: ShardId,
    },
    /// The registry's keys do not read.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The shard did not take the endorsement.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has this node's replica of `shard` endorse the replacement of a member
/// that clearly stopped, or the same members under other keys when those of
/// now are due, and returns the change it endorsed.
///
/// It endorses, through the shard's blocks, the change that seats a
/// standby node in the member's place, if a member stopped and a node
/// fits, unless it endorsed that change already. A shard that keeps the
/// registry reads it from its own replica; any other reads the registry
/// it follows from this node's replica of it, if it keeps one, or
/// else from the registry's members, which it reaches through `net`.
///
/// # Errors
///
/// [`Unendorsed`].
pub async fn replace(
    net: Net<'_>,
    committees: &Committees,
    shard: ShardId,
) -> Result<Option<Change>, Unendorsed> {
    let client = client(net);
    let replica = committees.get(&shard).ok_or(Unendorsed::NoReplica(shard))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unendorsed::Stranger(shard));
    }
    let standby = if let Some((registry, _version)) = replica.terms().following() {
        read(committees, &client, (replica, registry), &Standby::spans())
            .await
            .map(Standby::new)
            .ok_or(Unendorsed::Unread { shard, registry })?
    } else {
        // A shard that follows no registry may keep one: it reads its own
        // keys, as it decided them.
        let own = replica.read(|state| Standby::kept(state.kv())).await??;
        if !own.records(shard)? {
            return Err(Unendorsed::Unfollowing(shard));
        }
        own
    };
    let Some(change) = standby.change(shard, &replica.course())? else {
        return Ok(None);
    };
    let Some(change) = renewed(replica, &change).await? else {
        return Ok(None);
    };
    if replica.seconded(&change) {
        return Ok(None);
    }
    replica.second(change.clone()).await?;
    Ok(Some(change))
}

/// `change` with the members that stay under the keys they posted for the
/// epoch after, once enough did for a member to endorse it.
///
/// A member that sees another post its key posts its own, and those that
/// stopped post none.
///
/// # Errors
///
/// When this node's replica cannot post its key.
async fn renewed(
    replica: &BftReplica,
    change: &Change,
) -> Result<Option<Change>, oleaph_consensus::Error> {
    replica.renew(Tenure::Next).await?;
    let renewed = replica.renewed(change);
    Ok(renewed.filter(|next| replica.endorse(next).is_ok()))
}

/// Has this node's replica of `shard` endorse a split of the shard, and
/// returns the split it endorsed.
///
/// It endorses one if the shard's state is above the ceiling of the
/// registry it follows, unless it endorsed that split already. It reads
/// the ceiling as [`replace`] reads whom to seat.
///
/// # Errors
///
/// [`Unendorsed`].
pub async fn divide(
    net: Net<'_>,
    committees: &Committees,
    shard: ShardId,
) -> Result<Option<Division>, Unendorsed> {
    let replica = committees.get(&shard).ok_or(Unendorsed::NoReplica(shard))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unendorsed::Stranger(shard));
    }
    let (registry, _version) = replica
        .terms()
        .following()
        .ok_or(Unendorsed::Unfollowing(shard))?;
    let client = client(net);
    let standby = read(committees, &client, (replica, registry), &Standby::spans())
        .await
        .map(Standby::new)
        .ok_or(Unendorsed::Unread { shard, registry })?;
    let ceiling = standby.ceiling()?;
    if !replica.outgrows(ceiling) {
        return Ok(None);
    }
    // The members vote with other keys in the shard the split makes: one
    // that posted none has no vote there. While one is away, the shard grows
    // a little first, as it may be back soon, or another seated in its place.
    let span = replica.read(|state| state.shard().epoch()).await?;
    replica.renew(Tenure::Heir(span)).await?;
    if !replica.is_split_due(ceiling) {
        return Ok(None);
    }
    gather(|| replica.knows_heirs(ceiling)).await;
    let Some(division) = replica.division(ceiling) else {
        return Ok(None);
    };
    let split = Reshaping::Split(division.clone());
    if replica.reshapes(&split) {
        return Ok(None);
    }
    replica.reshape(split).await?;
    Ok(Some(division))
}

/// Waits until this node `knows` the keys the members of a new shard vote
/// with there, but for no longer than [`POSTING`]: each is to have a vote, and
/// enough posted theirs for a split before the last member heard of it.
pub(super) async fn gather(mut knows: impl FnMut() -> bool + Send) {
    let all = async {
        while !knows() {
            sleep(LOOKING).await;
        }
    };
    let _all_or_late = timeout(POSTING, all).await;
}

/// The keys of `registry` in `spans`, as proofs that its committee, as
/// `replica`'s terms believe it, certified show them: from this node's own
/// replica of the registry, if it keeps one whose proofs check, or else
/// from a member of that committee.
pub(super) async fn read(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    (replica, registry): (&BftReplica, ShardId),
    spans: &[Span],
) -> Option<Entries> {
    let windows: Vec<_> = spans.iter().cloned().map(Window::from).collect();
    let proven = prove(
        committees,
        client,
        (replica, registry),
        (&windows, Deadline::ZERO),
    )
    .await;
    proven.map(|(_proofs, entries)| entries)
}

/// How long this node's own replica may take to have its committee say
/// something anew.
const PATIENCE: Duration = Duration::from_secs(1);

/// The keys each of `windows` asks for, read as [`read`] does, with the
/// proofs, for the shard of `replica` to act on: of a state that committee
/// vouched for at `since` or later.
pub(super) async fn prove(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    (replica, registry): (&BftReplica, ShardId),
    (windows, since): (&[Window], Deadline),
) -> Option<(Listed, Entries)> {
    let terms = replica.terms();
    let vouchers = terms.believes(registry)?;
    let open = |listed: &Listed| listed.entries(registry, vouchers, windows).ok();
    let own = match committees.get(&registry) {
        Some(source) => {
            let listed = source.listed_since(windows, since);
            timeout(PATIENCE, listed).await.ok().flatten()
        }
        None => None,
    };
    if let Some(proven) = own.and_then(|listed| open(&listed).map(|entries| (listed, entries))) {
        return Some(proven);
    }
    let members = vouchers.committee().members();
    let listed = client
        .listed(registry, members, (windows.to_vec(), since), |listed| {
            open(listed).is_some()
        })
        .await?;
    let entries = open(&listed)?;
    Some((listed, entries))
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::{LOOKING, POSTING, gather};

    #[tokio::test(start_paused = true)]
    async fn it_waits_for_the_keys_and_no_longer_than_they_have() {
        let began = Instant::now();
        let mut looks = 0_u8;
        gather(|| {
            looks += 1;
            looks == 3
        })
        .await;
        assert_eq!(began.elapsed(), 2 * LOOKING, "it looks again and again");
        gather(|| true).await;
        assert_eq!(began.elapsed(), 2 * LOOKING, "it has them");
        gather(|| false).await;
        assert_eq!(began.elapsed(), 2 * LOOKING + POSTING, "one is away");
    }
}
