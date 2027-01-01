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
//! Where the space was then, and who decided that shard, the directory
//! [remembers](super::bygone).

use oleaph_bft::{Bygone, Errand, Move, Proofs, Residence, Tenant};
use oleaph_crypto::Principal;
use oleaph_storage::{Deadline, FieldedState, WriteBatch};

use super::bygone::{forgotten, listing, unlisted, vouched, was_on};
use super::entry::{Listed, Moving, Phase, Recalling};
use super::heirs::settled;
use super::load::Load;
use super::{MOVED, Taking, Unlistable, count, held, next, standings};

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
    let then = was_on(kv, tenant, at)?.unwrap_or(here);
    let (to, load) = Load::emptiest(kv, Some(here))?;
    let number = next(held(kv, MOVED, count)?.unwrap_or(0))?;
    let today = standings::of(kv, then)?;
    let bygone = Bygone::new(then, at, vouched(kv, then, (at, today.as_ref()))?);
    let recall = Errand::Recall(tenant, Move::new(number, here), bygone);
    let batch = load
        .ask(WriteBatch::new(), to, &recall)?
        .put(MOVED, number.to_le_bytes());
    let batch = listing(batch, then, tenant);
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
