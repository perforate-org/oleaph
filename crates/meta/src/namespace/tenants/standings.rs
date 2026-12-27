//! Where the shards of a directory stand: the committee each is in the hands
//! of, and where its members listen.
//!
//! A steward says so of a shard before any namespace is there, and may say
//! otherwise until one is. From then on the shard's own committees alone
//! take it on, each handing it to the next ([`Succession`]): no steward puts
//! another committee under namespaces that are there.

use std::ops::Bound;

use oleaph_bft::Succession;
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, WriteBatch};

use super::{Unlistable, held, numbered, shard_of};
use crate::nodes::standing::Standing;
use crate::whole;

const STANDINGS: &[u8] = b"tenants/standing/";

/// The key of where `shard` stands.
#[must_use]
pub fn key(shard: ShardId) -> Vec<u8> {
    numbered(STANDINGS, shard.get())
}

/// Where the directory in `kv` says that `shard` stands, if it does.
///
/// # Errors
///
/// When what `kv` holds of it does not read.
pub fn of(kv: &FieldedState, shard: ShardId) -> Result<Option<Standing>, Unlistable> {
    held(kv, &key(shard), Standing::decode)
}

/// Where each shard stands that the directory in `kv` says it of, by their
/// ids.
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn all(kv: &FieldedState) -> Result<Vec<(ShardId, Standing)>, Unlistable> {
    let (first, last) = (key(ShardId::new(0)), key(ShardId::new(u64::MAX)));
    let records = kv.range(Bound::Included(&first), Bound::Included(&last));
    let standings = records.map(|record| {
        let (key, bytes) = record?;
        let standing = whole(&bytes, Standing::decode).map_err(Unlistable::Unreadable)?;
        Ok((shard_of(&key, STANDINGS)?, standing))
    });
    standings.collect()
}

/// What the directory says once `shard` stands as `standing` tells.
pub(super) fn say(shard: ShardId, standing: &Standing) -> WriteBatch {
    WriteBatch::new().put(key(shard), standing.to_bytes())
}

/// What the directory in `kv` says once `shard` went on by `succession`.
pub(super) fn succeed(
    kv: &FieldedState,
    shard: ShardId,
    succession: &Succession,
) -> Result<WriteBatch, Unlistable> {
    let today = of(kv, shard)?.ok_or(Unlistable::Unplaced(shard))?;
    let next = today
        .after(succession)
        .map_err(|rejection| Unlistable::Unsucceeded(shard, rejection))?;
    Ok(say(shard, &next))
}
