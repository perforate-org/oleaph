//! Where the spaces of a directory were, and who decided its shards, for
//! [as long](KEPT) as a space may be [brought back](super::Ask::Recall) as it was;
//! and which are to be.
//!
//! ```text
//! tenants/was/<number><until>      the shard that a space was on until this
//!                                  moment, since the one before
//! tenants/stood/<shard><epoch>     until when a shard was in this epoch, as
//!                                  the directory was told, and the name of
//!                                  who vouched for it
//! tenants/recalling/<shard><number>
//!                                  empty: a space is to come from the record of
//!                                  this shard
//! ```
//!
//! Moments in keys are in nanoseconds and big-endian, as numbers are.

use std::collections::BTreeSet;
use std::ops::Bound;
use std::time::Duration;

use oleaph_bft::{Bygone, Errand, Tenant};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, FieldedState, Limit, Order, Span, Window, WriteBatch};

use super::load::{Asked, errand};
use super::{Unlistable, numbered};
use crate::nodes::standing::Standing;
use crate::whole;

const WAS: &[u8] = b"tenants/was/";
const STOOD: &[u8] = b"tenants/stood/";
const RECALLING: &[u8] = b"tenants/recalling/";

/// For how long after the moment a space may be brought back as it was.
const KEPT: Duration = Duration::from_secs(90 * 86_400);

/// The last moment of which nothing is kept at `now`.
pub(super) fn forgotten(now: Deadline) -> Deadline {
    let kept = u64::try_from(KEPT.as_nanos()).unwrap_or(u64::MAX);
    Deadline::from_nanos(now.nanos().saturating_sub(kept))
}

/// The key under `prefix` of `number`, and of `second` of it.
fn twice(prefix: &[u8], (number, second): (u64, u64)) -> Vec<u8> {
    [numbered(prefix, number), second.to_be_bytes().to_vec()].concat()
}

/// The second number of `key`, one that [`twice`] made.
fn second_in(key: &[u8]) -> Result<u64, Unlistable> {
    let last = key.last_chunk().ok_or(DecodeError::Invalid);
    Ok(u64::from_be_bytes(*last.map_err(Unlistable::Unreadable)?))
}

/// What `kv` holds under `prefix` of `number`, as `decode` reads it, by the
/// second number of each, which is `first` or more.
fn of<T>(
    kv: &FieldedState,
    prefix: &[u8],
    (number, first): (u64, u64),
    decode: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<(u64, T)>, Unlistable> {
    let (first, last) = (
        twice(prefix, (number, first)),
        twice(prefix, (number, u64::MAX)),
    );
    let records = kv.range(Bound::Included(&first), Bound::Included(&last));
    let read = records.map(|record| {
        let (key, bytes) = record?;
        let value = whole(&bytes, &decode).map_err(Unlistable::Unreadable)?;
        Ok((second_in(&key)?, value))
    });
    read.collect()
}

fn shard(reader: &mut Reader<'_>) -> Result<ShardId, DecodeError> {
    reader.read().map(ShardId::new)
}

/// `batch`, which also notes that `tenant` was on `shard` until `until`.
pub(super) fn left(
    kv: &FieldedState,
    batch: WriteBatch,
    (tenant, shard_left): (Tenant, ShardId),
    until: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let old = of(kv, WAS, (tenant.get(), 0), shard)?.into_iter();
    let old = old.take_while(|(before, _)| *before <= forgotten(until).nanos());
    let batch = old.fold(batch, |batch, (before, _)| {
        batch.delete(twice(WAS, (tenant.get(), before)))
    });
    Ok(batch.put(
        twice(WAS, (tenant.get(), until.nanos())),
        shard_left.get().to_le_bytes(),
    ))
}

/// The shard that `tenant` was on right before the second of `at` began, if it
/// left that since.
pub(super) fn was_on(
    kv: &FieldedState,
    tenant: Tenant,
    at: Deadline,
) -> Result<Option<ShardId>, Unlistable> {
    // One that came to a shard in the last second before held its writes there by
    // its end.
    let after = Bygone::begun(at).next();
    let was = of(kv, WAS, (tenant.get(), after.nanos()), shard)?;
    Ok(was.first().map(|(_, shard)| *shard))
}

/// `batch`, which also forgets where `tenant` was.
pub(super) fn erased(
    kv: &FieldedState,
    batch: WriteBatch,
    tenant: Tenant,
) -> Result<WriteBatch, Unlistable> {
    let was = of(kv, WAS, (tenant.get(), 0), shard)?.into_iter();
    Ok(was.fold(batch, |batch, (until, _)| {
        batch.delete(twice(WAS, (tenant.get(), until)))
    }))
}

/// Until when a shard was in an epoch, and the name of who vouched for it.
fn stint(reader: &mut Reader<'_>) -> Result<(Deadline, Digest), DecodeError> {
    Ok((
        Deadline::from_nanos(reader.read()?),
        Digest::new(reader.read()?),
    ))
}

/// `batch`, which also notes that `shard` stood as `before` tells until `now`.
pub(super) fn stood(
    kv: &FieldedState,
    batch: WriteBatch,
    (shard, before): (ShardId, &Standing),
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let old = of(kv, STOOD, (shard.get(), 0), stint)?.into_iter();
    let old = old.filter(|(_, (until, _))| *until <= forgotten(now));
    let batch = old.fold(batch, |batch, (epoch, _)| {
        batch.delete(twice(STOOD, (shard.get(), epoch)))
    });
    let name = before.vouchers().name();
    let until = now.nanos().to_le_bytes();
    Ok(batch.put(
        twice(STOOD, (shard.get(), before.epoch().get())),
        [until.as_slice(), name.as_bytes()].concat(),
    ))
}

/// The names of who vouched for `shard` at `at`: of the one that did as far as
/// the directory in `kv` was told, and those before and after, as it is told of an epoch a
/// while after that began, and the clocks of two shards are not one.
pub(super) fn vouched(
    kv: &FieldedState,
    shard: ShardId,
    (at, today): (Deadline, Option<&Standing>),
) -> Result<BTreeSet<Digest>, Unlistable> {
    let stints = of(kv, STOOD, (shard.get(), 0), stint)?;
    let before = stints.iter().filter(|(_, (until, _))| *until <= at).count();
    let today = today.map(|standing| standing.vouchers().name());
    let names = stints.into_iter().map(|(_, (_, name))| name).chain(today);
    let first = before.saturating_sub(1);
    let around = before.saturating_sub(first).saturating_add(2);
    Ok(names.skip(first).take(around).collect())
}

/// `batch`, which also says that `tenant` is to come from the record of `shard`.
pub(super) fn listing(batch: WriteBatch, shard: ShardId, tenant: Tenant) -> WriteBatch {
    batch.put(key(shard, tenant), [])
}

/// The key that says that `tenant` is to come from the record of `shard`.
fn key(shard: ShardId, tenant: Tenant) -> Vec<u8> {
    twice(RECALLING, (shard.get(), tenant.get()))
}

/// Where the directory lists the spaces that are to come from the record of
/// `shard`, `most` of them: whoever keeps that record looks there, and which
/// shard [takes](Listed::goes_to) each.
#[must_use]
pub fn from(shard: ShardId, most: u64) -> Option<Window> {
    let of = |number| twice(RECALLING, (shard.get(), number));
    let span = Span::new(of(0), End::Before([of(u64::MAX), vec![0]].concat()))?;
    Some(Window::new(span, Order::Ascending, Limit::entries(most)))
}

/// The space that is listed under `key`, one of those [`from`] tells of.
#[must_use]
pub fn listed(key: &[u8]) -> Option<Tenant> {
    second_in(key).ok().map(Tenant::new)
}

/// `batch`, which also says no longer that what the errand `asked` recalls is to come
/// from a record, if it recalls anything.
pub(super) fn unlisted(
    kv: &FieldedState,
    batch: WriteBatch,
    asked: Asked,
) -> Result<WriteBatch, Unlistable> {
    Ok(match errand(kv, asked)? {
        Some(Errand::Recall(tenant, _, bygone)) => batch.delete(key(bygone.shard(), tenant)),
        _ => batch,
    })
}
