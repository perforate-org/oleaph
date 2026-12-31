//! Founding the shards that a directory of spaces asks for.
//!
//! The directory asks the committee of a shard that is there already to found
//! another ([`founding`]). Each member whose operator lets its node found
//! shards reads that, posts the key it is to vote with there through the
//! blocks of its shard, and endorses the founding that names the keys posted.
//! Once a quorum did, a member of the directory tells it so, and the new shard
//! starts on every member as its shard follows the directory: on those too
//! whose operators did not let them, as no fewer than all keep it safe.
//!
//! A shard costs the memory, disk and work of each of its members, whoever
//! asks for it, so that a node founds none unless told how many.

use std::collections::BTreeMap;

use oleaph_bft::{Reshaping, Tenure};
use oleaph_charter::Keeps;
use oleaph_consensus::Replicated as _;
use oleaph_meta::tenants::founding::{self, Stage, Wanted};
use oleaph_net::BftReplica;
use oleaph_shard::ShardId;
use oleaph_storage::Span;

use super::endorse::{Unendorsed, gather, read};
use crate::charter::Committees;
use crate::{Net, client};

/// Has this node's replicas of the `shared` shards endorse the shards that
/// their directories ask them for, `room` of them at most, with those endorsed
/// before that did not start yet.
///
/// None that `is_gone`, which it had before: a
/// directory that was taken back to an earlier time may ask for one again,
/// which this node would not start.
pub async fn attend(
    net: Net<'_>,
    committees: &Committees,
    (shared, is_gone): (
        &BTreeMap<ShardId, Keeps>,
        impl Fn(ShardId) -> bool + Send + Sync,
    ),
    room: usize,
) {
    let mut left = room;
    for (shard, keeps) in shared {
        let Keeps::Shared(rules) = keeps else {
            continue;
        };
        let Some((replica, after)) = committees.get(shard).zip(left.checked_sub(1)) else {
            continue;
        };
        let wanted = wanted(net, committees, (replica, rules.directory())).await;
        // A shard this node holds started, or is no new one.
        let wanted = wanted.filter(|wanted| !committees.contains_key(&wanted.shard()));
        let Some(wanted) = wanted.filter(|wanted| !is_gone(wanted.shard())) else {
            continue;
        };
        left = after;
        if wanted.stage() == Stage::Wanted {
            // What does not come about is tried again on the next round.
            drop(consent(replica, wanted).await);
        }
    }
}

/// The shard that `directory` asks the committee of `replica` for, if a member
/// of the directory proves that it does.
async fn wanted(
    net: Net<'_>,
    committees: &Committees,
    (replica, directory): (&BftReplica, ShardId),
) -> Option<Wanted> {
    let key = founding::key(replica.shard().id());
    let alone = Span::new(
        key.as_slice(),
        oleaph_storage::End::Before([&key, [0].as_slice()].concat()),
    )?;
    let entries = read(committees, &client(net), (replica, directory), &[alone]).await?;
    let (_key, bytes) = entries.first()?;
    Wanted::from_bytes(bytes).ok()
}

/// Has `replica` endorse that its committee founds the shard `wanted`, once
/// enough members posted the keys they vote with there, unless it did.
///
/// # Errors
///
/// [`Unendorsed`].
async fn consent(replica: &BftReplica, wanted: Wanted) -> Result<(), Unendorsed> {
    let here = replica.shard().id();
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unendorsed::Stranger(here));
    }
    replica.renew(Tenure::Founder(wanted.round())).await?;
    // One that posts none in time has no vote in the new shard at first.
    gather(|| replica.knows_founders(wanted.shard(), wanted.round())).await;
    let Some(founding) = replica.founding(wanted.shard(), wanted.round()) else {
        return Ok(());
    };
    let found = Reshaping::Found(founding);
    if !replica.reshapes(&found) {
        replica.reshape(found).await?;
    }
    Ok(())
}
