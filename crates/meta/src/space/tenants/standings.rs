//! Where the shards of a directory stand: the committee each is in the hands
//! of, and where its members listen.
//!
//! A steward says so of a shard before any space is there, and may say
//! otherwise until one is. From then on the shard's own committees alone
//! take it on, each handing it to the next ([`Succession`]): no steward puts
//! another committee under spaces that are there.
//!
//! The directory counts how often it said anything of this, which orders what
//! the shards that follow it learn.

use std::ops::Bound;

use oleaph_bft::Succession;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, FieldedState, Span, WriteBatch};

use super::{Unlistable, count, held, next, numbered, recalling, shard_of};
use crate::nodes::standing::Standing;
use crate::{alone, under, whole};

const STANDINGS: &[u8] = b"tenants/standing/";
/// The key of how often the directory said where a shard stands.
const SAID: &[u8] = b"tenants/said";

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

/// The spans of all that the directory says of where its shards stand, which
/// [`told`] reads.
pub(super) fn spans() -> [Option<Span>; 2] {
    [alone(SAID.to_vec()), under(STANDINGS)]
}

/// One record of what a directory says of where its shards stand.
pub(super) enum Told {
    /// How often it said anything of it.
    Said(u64),
    /// Where this shard stands.
    Stands(ShardId, Standing),
}

/// What the record under `key` with the value `bytes` says of where shards
/// stand; `None` of any other record.
pub(super) fn told(key: &[u8], bytes: &[u8]) -> Result<Option<Told>, Unlistable> {
    let told = if key == SAID {
        Told::Said(whole(bytes, count).map_err(Unlistable::Unreadable)?)
    } else if key.starts_with(STANDINGS) {
        let standing = whole(bytes, Standing::decode).map_err(Unlistable::Unreadable)?;
        Told::Stands(shard_of(key, STANDINGS)?, standing)
    } else {
        return Ok(None);
    };
    Ok(Some(told))
}

/// How often the directory in `kv` said where a shard stands.
pub(super) fn said(kv: &FieldedState) -> Result<u64, Unlistable> {
    Ok(held(kv, SAID, count)?.unwrap_or(0))
}

/// What the directory in `kv` says once `shard` stands as `standing` tells, from
/// `now` on.
pub(super) fn say(
    kv: &FieldedState,
    (shard, standing): (ShardId, &Standing),
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let said = next(said(kv)?)?;
    Ok(before(kv, WriteBatch::new(), shard, now)?
        .put(SAID, said.to_le_bytes())
        .put(key(shard), standing.to_bytes()))
}

/// `batch`, which also notes how `shard` stood until `now`.
fn before(
    kv: &FieldedState,
    batch: WriteBatch,
    shard: ShardId,
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    match of(kv, shard)? {
        Some(before) => recalling::stood(kv, batch, (shard, &before), now),
        None => Ok(batch),
    }
}

/// `batch`, after which the directory in `kv` says no longer where `shard` stands,
/// from `now` on.
pub(super) fn forget(
    kv: &FieldedState,
    batch: WriteBatch,
    shard: ShardId,
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let said = next(said(kv)?)?;
    let batch = before(kv, batch, shard, now)?;
    Ok(batch.put(SAID, said.to_le_bytes()).delete(key(shard)))
}

/// What the directory in `kv` says once `shard` went on by `succession`, as it is
/// told at `now`.
pub(super) fn succeed(
    kv: &FieldedState,
    (shard, succession): (ShardId, &Succession),
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let today = of(kv, shard)?.ok_or(Unlistable::Unplaced(shard))?;
    let next = today
        .after(succession)
        .map_err(|rejection| Unlistable::Unsucceeded(shard, rejection))?;
    say(kv, (shard, &next), now)
}
