//! Shards that go on in place of others of a directory.
//!
//! When too many members of a shard are gone for good, its operators start
//! another from an archive, as the shard was at some moment. The one that is gone
//! proves nothing any more, so that a quorum of the directory's own committee
//! says which shard goes on in place of it ([`Heir`](oleaph_bft::Heir)). The
//! directory went on since that moment, and the new shard did not. So what the new one has of a
//! space may be all there is, or older than what another shard has, or nothing.
//!
//! From then on every space that was there, was to come or left a copy is to be
//! led on ([`Ask::Adopt`](super::Ask::Adopt)).
//!
//! `specs/restoring` models this.
//!
//! Every space that is on a shard, on its way there, or left a copy, has an
//! errand of that shard here, under the place it was asked at. One that is led
//! on takes it along: the new shard ran it, as the first did, or is asked it
//! anew. So the spaces that are yet to be led on from a shard are those that it
//! has an errand of.
//!
//! ```text
//! tenants/heir/<shard>             which shard goes on in place of this one,
//!                                  and how many errands it had run then,
//!                                  u64 each: for good
//! tenants/clearing/<shard>         the place of the last errand that had a
//!                                  shard erase what is not to be there, u64
//! ```

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_bft::{Errand, Tenant};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, WriteBatch};

use super::entry::Listed;
use super::load::Load;
use super::{OPENED, Unlistable, count, held, numbered, shard_of, tenant};
use crate::whole;

const HEIRS: &[u8] = b"tenants/heir/";
const CLEARING: &[u8] = b"tenants/clearing/";

/// The shard that goes on in place of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heir {
    shard: ShardId,
    /// How many errands of the other it had run at the moment it goes on from.
    ran: u64,
}

impl Heir {
    pub(super) const fn new(shard: ShardId, ran: u64) -> Self {
        Self { shard, ran }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(self) -> ShardId {
        self.shard
    }

    /// How many errands of the other it had run by then.
    pub(super) const fn ran(self) -> u64 {
        self.ran
    }

    pub(super) fn to_bytes(self) -> Vec<u8> {
        [self.shard.get(), self.ran].map(u64::to_le_bytes).concat()
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shard: ShardId::new(reader.read()?),
            ran: reader.read()?,
        })
    }
}

/// The key of the shard that goes on in place of `shard`.
pub(super) fn key(shard: ShardId) -> Vec<u8> {
    numbered(HEIRS, shard.get())
}

/// The key of the place of the last errand that had `shard` erase what is not to
/// be there.
pub(super) fn clearing(shard: ShardId) -> Vec<u8> {
    numbered(CLEARING, shard.get())
}

/// The shard that the directory in `kv` says goes on in place of `shard`, if
/// one does.
///
/// # Errors
///
/// When what `kv` holds of it does not read.
pub fn of(kv: &FieldedState, shard: ShardId) -> Result<Option<Heir>, Unlistable> {
    held(kv, &key(shard), Heir::decode)
}

/// Every shard in place of which another goes on, by their ids, each with that.
fn all(kv: &FieldedState) -> Result<Vec<(ShardId, Heir)>, Unlistable> {
    let (first, last) = (numbered(HEIRS, 0), numbered(HEIRS, u64::MAX));
    let records = kv.range(Bound::Included(&first), Bound::Included(&last));
    let heirs = records.map(|record| {
        let (key, bytes) = record?;
        let heir = whole(&bytes, Heir::decode).map_err(Unlistable::Unreadable)?;
        Ok((shard_of(&key, HEIRS)?, heir))
    });
    heirs.collect()
}

/// The shard in place of which `heir` goes on, if it does.
pub(super) fn before(kv: &FieldedState, heir: ShardId) -> Result<Option<ShardId>, Unlistable> {
    let mut all = all(kv)?.into_iter();
    let found = all.find(|(_, one)| one.shard == heir);
    Ok(found.map(|(shard, _)| shard))
}

/// The spaces that the errands of `shard` which the directory in `kv` keeps are
/// about, in the order of those: `most` at most, and but for the one that had it
/// erase what is not to be there.
fn about(kv: &FieldedState, shard: ShardId, most: usize) -> Result<Vec<Tenant>, Unlistable> {
    let (first, last) = (Errand::key(shard, 0), Errand::key(shard, u64::MAX));
    let clearing = cleared(kv, shard)?.map(|place| Errand::key(shard, place));
    let is_clearing = |key: &[u8]| clearing.as_deref() == Some(key);
    let kept = kv.range(Bound::Included(&first), Bound::Included(&last));
    let kept = kept.filter(|kept| !matches!(kept, Ok((key, _)) if is_clearing(key)));
    let about = kept.take(most).map(|record| {
        let (_key, bytes) = record?;
        let errand = whole(&bytes, Errand::decode).map_err(Unlistable::Unreadable)?;
        Ok(errand.tenant())
    });
    about.collect()
}

/// Whether no space is on `shard`, on its way there, or left a copy.
pub(super) fn is_rid(kv: &FieldedState, shard: ShardId) -> Result<bool, Unlistable> {
    Ok(about(kv, shard, 1)?.is_empty())
}

/// The first `most` spaces that are yet to be led on, each with the
/// shard that goes on in place of theirs.
///
/// A proof of what that holds under [`Tenant::record`] is what an [`Ask::Adopt`](super::Ask::Adopt) takes.
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn behind(kv: &FieldedState, most: usize) -> Result<BTreeMap<Tenant, ShardId>, Unlistable> {
    let mut behind = BTreeMap::new();
    for (shard, _) in all(kv)? {
        for tenant in about(kv, shard, most.saturating_sub(behind.len()))? {
            let entry = Listed::of(kv, tenant)?.ok_or(Unlistable::Unlisted(tenant))?;
            behind.extend(gone(kv, &entry)?.map(|(_, heir)| (tenant, heir.shard)));
        }
    }
    Ok(behind)
}

/// The shards that go on in place of others and share spaces now, once every
/// space of those was led on: what one of them has of a space that is not
/// [there](absent) is to be [cleared](super::Ask::Clear).
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn settling(kv: &FieldedState) -> Result<Vec<ShardId>, Unlistable> {
    let mut settling = Vec::new();
    for (shard, heir) in all(kv)? {
        if Load::of(kv, heir.shard)?.is_some() && is_rid(kv, shard)? {
            settling.push(heir.shard);
        }
    }
    Ok(settling)
}

/// The first `most` spaces after `last` that the directory in `kv` ever opened
/// and that `shard` is not to have anything of.
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn absent(
    kv: &FieldedState,
    shard: ShardId,
    (last, most): (Tenant, usize),
) -> Result<Vec<Tenant>, Unlistable> {
    let opened = held(kv, OPENED, tenant)?.map_or(0, Tenant::get);
    let numbers = last.get().saturating_add(1)..=opened;
    let absent = numbers.map(Tenant::new).filter_map(|one| {
        let is_there = is_there(kv, shard, one);
        is_there
            .map(|is_there| (!is_there).then_some(one))
            .transpose()
    });
    absent.take(most).collect()
}

/// The first shard that the space of `entry` is to be led on from, and the one
/// that goes on in place of that. Where it goes to comes before where it is, as
/// only a shard that is there can be asked to expect it from another.
pub(super) fn gone(
    kv: &FieldedState,
    entry: &Listed,
) -> Result<Option<(ShardId, Heir)>, Unlistable> {
    for shard in entry.shards() {
        if let Some(heir) = of(kv, shard)? {
            return Ok(Some((shard, heir)));
        }
    }
    Ok(None)
}

/// Whether `shard` is to hold `tenant`, or holds what is yet to be erased of it.
fn is_there(kv: &FieldedState, shard: ShardId, tenant: Tenant) -> Result<bool, Unlistable> {
    let entry = Listed::of(kv, tenant)?;
    Ok(entry.is_some_and(|entry| entry.shards().any(|one| one == shard)))
}

/// Space `tenant`, which `kv` lists, and which is not to be led on.
pub(super) fn settled(kv: &FieldedState, tenant: Tenant) -> Result<Listed, Unlistable> {
    let entry = Listed::of(kv, tenant)?.ok_or(Unlistable::Unlisted(tenant))?;
    match gone(kv, &entry)? {
        Some(_) => Err(Unlistable::Behind(tenant)),
        None => Ok(entry),
    }
}

/// The place of the last errand that had `shard` erase what is not to be there.
fn cleared(kv: &FieldedState, shard: ShardId) -> Result<Option<u64>, Unlistable> {
    held(kv, &clearing(shard), count)
}

/// `batch`, which also forgets the last errand that had `shard` erase what is
/// not to be there.
pub(super) fn unclear(
    kv: &FieldedState,
    batch: WriteBatch,
    shard: ShardId,
) -> Result<WriteBatch, Unlistable> {
    Ok(match cleared(kv, shard)? {
        Some(place) => batch
            .delete(Errand::key(shard, place))
            .delete(clearing(shard)),
        None => batch,
    })
}
