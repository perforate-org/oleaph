//! Where the shards of a directory stand: the committee each is in the hands
//! of, and where its members listen.
//!
//! A steward says so of a shard before any namespace is there, and may say
//! otherwise until one is. From then on the shard's own committees alone
//! take it on, each handing it to the next ([`Succession`]): no steward puts
//! another committee under namespaces that are there.
//!
//! The shards follow the directory by it ([`Listings`]): each believes the
//! others' committees as the directory tells of them, with a count of how
//! often it said anything of them, which orders what they learn.
//!
//! [`Listings`]: crate::global::Listings

use std::ops::Bound;

use oleaph_bft::{Granted, Listing, Peers, Succession};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, NamespaceId, Span, WriteBatch};

use super::{Unlistable, held, numbered, shard_of};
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

/// The spans of all that the directory says of where its shards stand.
pub(crate) fn spans() -> [Option<Span>; 2] {
    [alone(SAID.to_vec()), under(STANDINGS)]
}

/// What `entries` list for a shard that follows the directory, if they hold
/// what a directory says in its [`spans`]: the committees of its shards. It
/// grants nothing.
pub(crate) fn listing(entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Option<Listing>, Unlistable> {
    let mut said = None;
    let mut peers = Peers::none();
    for (key, bytes) in entries {
        if key == SAID {
            said = Some(whole(bytes, count).map_err(Unlistable::Unreadable)?);
        } else if key.starts_with(STANDINGS) {
            let shard = shard_of(key, STANDINGS)?;
            let standing = whole(bytes, Standing::decode).map_err(Unlistable::Unreadable)?;
            peers = peers
                .with(shard, standing.vouchers().clone())
                .keeping(shard, NamespaceId::DEFAULT);
        }
    }
    Ok(said.map(|said| Listing::new(said, peers, Granted::default())))
}

/// Reads how often the directory said where a shard stands.
fn count(reader: &mut Reader<'_>) -> Result<u64, DecodeError> {
    reader.read()
}

/// What the directory in `kv` says once `shard` stands as `standing` tells.
pub(super) fn say(
    kv: &FieldedState,
    shard: ShardId,
    standing: &Standing,
) -> Result<WriteBatch, Unlistable> {
    let said = held(kv, SAID, count)?.unwrap_or(0);
    let said = said.checked_add(1).ok_or(Unlistable::Exhausted)?;
    Ok(WriteBatch::new()
        .put(SAID, said.to_le_bytes())
        .put(key(shard), standing.to_bytes()))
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
    say(kv, shard, &next)
}
