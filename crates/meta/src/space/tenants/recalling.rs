//! Spaces that are brought back as they were at a moment gone by.
//!
//! The owner of a space asks for it ([`Ask::Recall`](super::Ask::Recall)). Another
//! shard than the one that has it then takes what the shard that had it at the moment
//! held of it, which comes from the record of that one's heights, and no other
//! space of either is touched. Meanwhile the space is where it was, and its
//! writers write to it. Once all that it held then came to the other
//! ([`Ask::Learn`](super::Ask::Learn)), it moves there as any does. Until then its
//! owner may have it stay as it is ([`Ask::Keep`](super::Ask::Keep)).
//!
//! The directory notes where each space was, and who decided each shard, for
//! [as long](KEPT) as one may be brought back.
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

use oleaph_bft::{Bygone, Errand, Move, Proofs, Residence, Tenant};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, FieldedState, Limit, Order, Span, Window, WriteBatch};

use super::entry::{Listed, Moving, Phase, Recalling};
use super::heirs::settled;
use super::load::{Asked, Load, errand};
use super::{MOVED, Taking, Tenants, Unlistable, count, held, next, numbered, standings};
use crate::nodes::standing::Standing;
use crate::whole;

const WAS: &[u8] = b"tenants/was/";
const STOOD: &[u8] = b"tenants/stood/";
const RECALLING: &[u8] = b"tenants/recalling/";

/// For how long after the moment a space may be brought back as it was.
const KEPT: Duration = Duration::from_secs(90 * 86_400);

/// The last moment of which nothing is kept at `now`.
fn forgotten(now: Deadline) -> Deadline {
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
fn vouched(
    kv: &FieldedState,
    shard: ShardId,
    at: Deadline,
) -> Result<BTreeSet<Digest>, Unlistable> {
    let stints = of(kv, STOOD, (shard.get(), 0), stint)?;
    let before = stints.iter().filter(|(_, (until, _))| *until <= at).count();
    let today = standings::of(kv, shard)?.map(|standing| standing.vouchers().name());
    let names = stints.into_iter().map(|(_, (_, name))| name).chain(today);
    let first = before.saturating_sub(1);
    let around = before.saturating_sub(first).saturating_add(2);
    Ok(names.skip(first).take(around).collect())
}

/// The key that says that `tenant` is to come from the record of `shard`.
fn listing(shard: ShardId, tenant: Tenant) -> Vec<u8> {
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
        Some(Errand::Recall(tenant, _, bygone)) => batch.delete(listing(bygone.shard(), tenant)),
        _ => batch,
    })
}

/// Has another shard take `tenant` as it was at `at`, at the word of `sender`,
/// at `now`.
///
/// One that has its shard to itself is not brought back so: that shard is
/// restored whole, and goes on [in place](super::heirs) of itself.
pub(super) fn recall(
    kv: &FieldedState,
    (sender, now): (Principal, Deadline),
    (tenant, at): (Tenant, Deadline),
) -> Result<WriteBatch, Unlistable> {
    let entry = owned(kv, sender, tenant)?;
    entry.stays(tenant)?;
    if entry.copy().is_some() {
        return Err(Unlistable::Moving(tenant));
    }
    if at > now || at <= forgotten(now) {
        return Err(Unlistable::Unrecorded(at));
    }
    let here = entry.shard();
    if let Taking::Only(_) = Load::holding(kv, here)?.taking() {
        return Err(Unlistable::Alone(tenant));
    }
    // One that came to a shard in the last second before held its writes there by
    // its end.
    let after = Bygone::begun(at).nanos().saturating_add(1);
    let was = of(kv, WAS, (tenant.get(), after), shard)?;
    let then = was.first().map_or(here, |(_, shard)| *shard);
    let (to, load) = Tenants::emptiest(kv, Some(here))?;
    let number = next(held(kv, MOVED, count)?.unwrap_or(0))?;
    let bygone = Bygone::new(then, at, vouched(kv, then, at)?);
    let recall = Errand::Recall(tenant, Move::new(number, here), bygone);
    let batch = load
        .ask(WriteBatch::new(), to, &recall)?
        .put(MOVED, number.to_le_bytes())
        .put(listing(then, tenant), []);
    let recalling = Recalling::new(Move::new(number, to), load.asked());
    entry
        .in_phase(Phase::Recalling(recalling))
        .list(batch, tenant)
}

/// Has `tenant` stay as it is, at the word of `sender`.
pub(super) fn keep(
    kv: &FieldedState,
    sender: Principal,
    tenant: Tenant,
) -> Result<WriteBatch, Unlistable> {
    let entry = owned(kv, sender, tenant)?;
    if !matches!(entry.phase(), Phase::Recalling(_)) {
        return Err(Unlistable::Kept(tenant));
    }
    let (batch, entry) = dropped(kv, WriteBatch::new(), (tenant, entry))?;
    entry.list(batch, tenant)
}

/// What the directory lists of `tenant`, if it is `sender`'s.
pub(super) fn owned(
    kv: &FieldedState,
    sender: Principal,
    tenant: Tenant,
) -> Result<Listed, Unlistable> {
    let entry = settled(kv, tenant)?;
    if entry.owner() == sender {
        Ok(entry)
    } else {
        Err(Unlistable::Foreign(sender))
    }
}

/// `batch`, in which `tenant`, of `entry`, is not brought back any more, and what
/// came of it is erased; nothing if it was not.
pub(super) fn dropped(
    kv: &FieldedState,
    batch: WriteBatch,
    (tenant, entry): (Tenant, Listed),
) -> Result<(WriteBatch, Listed), Unlistable> {
    let Phase::Recalling(recalling) = entry.phase() else {
        return Ok((batch, entry));
    };
    let asked = recalling.asked();
    let (to, _) = asked;
    let load = Load::holding(kv, to)?.less();
    let batch = load.ask(batch, to, &Errand::Erase(tenant))?;
    let batch = unlisted(kv, batch, asked)?;
    let entry = entry
        .in_phase(Phase::Open)
        .spending(asked)
        .copied(Some((to, load.asked())));
    Ok((batch, entry))
}

/// Has the shard of `tenant`, of `entry`, give it to the one that `recalling` is to,
/// if `proofs` show that all came there that it held then.
pub(super) fn recalled(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    tenant: Tenant,
    (entry, recalling): (Listed, Recalling),
) -> Result<WriteBatch, Unlistable> {
    let here = entry.shard();
    let (to, expected) = recalling.asked();
    let number = recalling.number();
    if !Residence::shown_recalled(proofs, (to, Move::new(number, here)), tenant) {
        return Err(Unlistable::Unproved(tenant));
    }
    let giver = Load::holding(kv, here)?;
    let going = Move::new(number, to);
    let batch = giver.ask(WriteBatch::new(), here, &Errand::Give(tenant, going))?;
    let moving = Moving::new(going, giver.asked(), expected);
    entry.in_phase(Phase::Moving(moving)).list(batch, tenant)
}
