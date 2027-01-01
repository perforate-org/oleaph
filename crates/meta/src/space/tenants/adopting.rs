//! What a directory does once a shard goes on in place of another.
//!
//! From then on the directory asks nothing of the old shard, and does nothing about
//! a space that was there, was to come or left a copy, until it is
//! [led on](adopt), on a proof of what the new shard has of it. That is the same
//! at any time before, as nothing was asked of that shard about the space.
//!
//! - One that stayed there since the moment is on the new shard.
//! - One that was opened there since is opened again.
//! - One that came there since is [lost](super::Phase::Lost), as the shard that
//!   gave it may have erased it: it is not opened again, empty, for its owner to
//!   find.
//! - One that was leaving may have come to the other shard. That is told to take
//!   it from the new shard alone, and [shows](answered) whether it had it
//!   by then. Nobody is led to the new shard before.
//! - One that was coming goes on to the new shard.
//! - One that was being brought [back](super::recalling), from or to there, is
//!   not any more: its owner may ask for it again.
//! - What the new shard has of a space that left, or was erased, since the moment
//!   is erased there: by what is found as the space is led on, or by whoever
//!   finds it [later](clear).
//!
//! `specs/restoring` models this.

use oleaph_bft::{Errand, Move, Proofs, Residence, Tenant};
use oleaph_codec::DecodeError;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, FieldedState, WriteBatch};

use super::entry::{Asking, Giver, Listed, Moving, Phase};
use super::founding::{self, Stage};
use super::heirs::{self, Heir, gone, settled};
use super::load::{Asked, Load, asking, errand, unasking};
use super::{SHARED, Unlistable, bygone, numbered, recalling, removing, standings};

/// Has the shard go on in place of `shard` that the committee of the directory
/// said does, if `proofs` show that it runs.
///
/// A steward said where it stands before. The committee signed for the domain that
/// it signs in, which tells it from any other shard of its id, so that no steward
/// puts another there. It is asked nothing yet, so that a proof of it, however old,
/// tells how many errands it ran by the moment it goes on from.
pub(super) fn replace(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    shard: ShardId,
) -> Result<WriteBatch, Unlistable> {
    let named = proofs.heir(shard).ok_or(Unlistable::Heirless(shard))?;
    let load = Load::of(kv, shard)?.ok_or(Unlistable::Unshared(shard))?;
    if let Some(before) = heirs::before(kv, shard)?
        && !heirs::is_rid(kv, before)?
    {
        return Err(Unlistable::Inhabited(shard));
    }
    let to = named.shard();
    removing::unused(kv, to)?;
    if Load::of(kv, to)?.is_some() {
        return Err(Unlistable::Shared(to));
    }
    let standing = standings::of(kv, to)?.ok_or(Unlistable::Unplaced(to))?;
    if standing.vouchers().domain() != named.domain() || !Errand::shows_running(proofs, to) {
        return Err(Unlistable::Misnamed(to));
    }
    let ran = Errand::shown_run(proofs, to).unwrap_or(0);
    let heir = Heir::new(to, ran);
    let batch = heirs::unclear(kv, WriteBatch::new(), shard)?;
    // Its committee is to found nothing any more. One that it did may run.
    let asked = founding::of(kv, shard)?;
    let batch = if asked.is_some_and(|wanted| wanted.stage() == Stage::Wanted) {
        batch.delete(founding::key(shard))
    } else {
        batch
    };
    Ok(standings::forget(kv, batch, shard, proofs.now())?
        .delete(numbered(SHARED, shard.get()))
        .put(numbered(SHARED, to.get()), load.from(ran).to_bytes())
        .put(heirs::key(shard), heir.to_bytes()))
}

/// What a shard that goes on in place of another has of a space, as far as
/// that matters to where the space is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Has {
    Nothing,
    /// Its writers may have written to it there, since this move, and it did not
    /// leave.
    Here(u64),
    /// It leaves, or was given away.
    Leaving,
    /// It is on its way there by this move.
    Awaits(Move),
}

impl From<Option<Residence>> for Has {
    fn from(residence: Option<Residence>) -> Self {
        match residence {
            None => Self::Nothing,
            Some(Residence::Here { since, .. }) => Self::Here(since),
            Some(Residence::Awaited(awaited)) => Self::Awaits(awaited.by()),
            Some(_) => Self::Leaving,
        }
    }
}

/// A space that is to be led on from the shard `from` to `heir`, which `load`
/// is of, and `has` that of it.
struct Adoption<'a> {
    kv: &'a FieldedState,
    tenant: Tenant,
    from: ShardId,
    heir: Heir,
    load: Load,
    has: Has,
    /// From when on the heir held it, if it landed there as it was to.
    landed: Option<Deadline>,
}

/// Leads `tenant` on from a shard in place of which another goes on, if `proofs`
/// show what that one has of it.
pub(super) fn adopt(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    tenant: Tenant,
) -> Result<WriteBatch, Unlistable> {
    let entry = Listed::of(kv, tenant)?.ok_or(Unlistable::Unlisted(tenant))?;
    let (from, heir) = gone(kv, &entry)?.ok_or(Unlistable::Ahead(tenant))?;
    let shown = Residence::shown(proofs, heir.shard(), tenant);
    let moving = entry.on_its_way();
    let landed = moving.and_then(|moving| {
        Residence::shown_landed(proofs, (heir.shard(), moving.number()), tenant)
    });
    let adoption = Adoption {
        kv,
        tenant,
        from,
        heir,
        load: Load::holding(kv, heir.shard())?,
        has: shown.map_err(|_| Unlistable::Ahead(tenant))?.into(),
        landed,
    };
    if let Some((_, place)) = entry.copy().filter(|(shard, _)| *shard == from) {
        return adoption.copy(entry, place);
    }
    if let Phase::Recalling(recalling) = entry.phase()
        && recalling.to() == from
    {
        let (_, place) = recalling.asked();
        let kept = adoption.copy(entry.in_phase(Phase::Open), place)?;
        return bygone::unlisted(kv, kept, (from, place));
    }
    let (entry, spent) = entry.unspent(from);
    let batch = unasking(WriteBatch::new(), &spent);
    match moving {
        Some(moving) if moving.to() == from => adoption.coming(batch, entry, moving),
        _ => {
            let batch = bygone::left(kv, batch, (tenant, from), proofs.now())?;
            let (batch, entry) = recalling::dropped(kv, batch, (tenant, entry))?;
            adoption.staying(batch, entry)
        }
    }
}

impl Adoption<'_> {
    /// The shard it is led to, once that is asked one more errand: this is its place.
    const fn asked(&self) -> Asked {
        (self.heir.shard(), self.load.asked())
    }

    /// `batch`, in which the errand of the shard that is gone at `place` is one
    /// of the shard that goes on, which holds the space by it, and its place there.
    ///
    /// That shard may not have run it, though it holds the space: a taker is asked
    /// for it again when its giver is gone. Then it is asked so too.
    fn keeping(&self, batch: WriteBatch, place: u64) -> Result<(WriteBatch, u64), Unlistable> {
        let errand = self.errand(place)?;
        if place >= self.heir.ran() {
            let batch = self.anew(batch, (place, &errand))?;
            return Ok((batch, self.load.asked()));
        }
        let batch = batch.delete(Errand::key(self.from, place)).put(
            numbered(SHARED, self.heir.shard().get()),
            self.load.more()?.to_bytes(),
        );
        let batch = asking(batch, (self.heir.shard(), place), &errand)?;
        Ok((batch, place))
    }

    /// Whether the shard that goes on went through what brought the space of
    /// `entry` to where it is: if not, whatever it has of that is of before.
    fn is_now(&self, entry: &Listed) -> Result<bool, Unlistable> {
        if entry.opened() < self.heir.ran() {
            return Ok(true);
        }
        let errand = self.errand(entry.opened())?;
        Ok(matches!(
            errand,
            Errand::Expect(_, by) | Errand::Recall(_, by, _)
                if self.has == Has::Here(by.number())
        ))
    }

    /// `batch`, in which the shard that goes on is asked `errand` in place of the one
    /// at `place` of the shard that is gone, and holds the space by it.
    fn anew(
        &self,
        batch: WriteBatch,
        (place, errand): (u64, &Errand),
    ) -> Result<WriteBatch, Unlistable> {
        let batch = batch.delete(Errand::key(self.from, place));
        // To open or expect one counts it.
        let load = if matches!(errand, Errand::Erase(_)) {
            self.load.more()?
        } else {
            self.load
        };
        load.ask(batch, self.heir.shard(), errand)
    }

    /// The errand of the shard that is gone at `place`.
    fn errand(&self, place: u64) -> Result<Errand, Unlistable> {
        let errand = errand(self.kv, (self.from, place))?;
        errand.ok_or(Unlistable::Unreadable(DecodeError::Invalid))
    }

    /// Leads the space of `entry` on, a copy of which was to be erased by the
    /// errand at `place`.
    fn copy(self, entry: Listed, place: u64) -> Result<WriteBatch, Unlistable> {
        let (entry, spent) = entry.unspent(self.from);
        let batch = unasking(WriteBatch::new(), &spent).delete(Errand::key(self.from, place));
        if self.has == Has::Nothing {
            return entry.copied(None).list(batch, self.tenant);
        }
        let batch = self
            .load
            .ask(batch, self.heir.shard(), &Errand::Erase(self.tenant))?;
        entry.copied(Some(self.asked())).list(batch, self.tenant)
    }

    /// Leads the space of `entry` on, which was coming by `moving`.
    fn coming(
        self,
        batch: WriteBatch,
        entry: Listed,
        moving: Moving,
    ) -> Result<WriteBatch, Unlistable> {
        let (number, expected) = (moving.number(), moving.expected());
        let by = Move::new(number, entry.shard());
        let (batch, place) = if [Has::Here(number), Has::Awaits(by)].contains(&self.has) {
            self.keeping(batch, expected)?
        } else {
            let expect = expecting(self.errand(expected)?, by);
            (self.anew(batch, (expected, &expect))?, self.load.asked())
        };
        let moving = moving.on_to(self.heir.shard(), place);
        if let Some(landed) = self.landed {
            let batch = bygone::unlisted(self.kv, batch, (self.from, expected))?;
            let moved = (self.tenant, moving);
            return entry.land(self.kv, batch, moved, (Phase::Open, landed));
        }
        let (batch, entry) = match entry.phase() {
            Phase::Asking(asking) => {
                let asking = Asking::new(moving, asking.giver());
                (batch, entry.in_phase(Phase::Asking(asking)))
            }
            // Another goes on in place of the giver too: it is told next.
            _ if heirs::of(self.kv, entry.shard())?.is_some() => {
                (batch, entry.in_phase(Phase::Moving(moving)))
            }
            Phase::Moving(_)
            | Phase::Open
            | Phase::Recalling(_)
            | Phase::Erasing(_)
            | Phase::Lost => self.redirected(batch, entry, moving)?,
        };
        entry.list(batch, self.tenant)
    }

    /// `batch`, which also has the giver of `entry` give it by `moving`, which goes
    /// to another shard than it did.
    fn redirected(
        &self,
        batch: WriteBatch,
        entry: Listed,
        moving: Moving,
    ) -> Result<(WriteBatch, Listed), Unlistable> {
        let giver = entry.shard();
        let load = Load::holding(self.kv, giver)?;
        let to = Move::new(moving.number(), moving.to());
        let batch = load.ask(batch, giver, &Errand::Give(self.tenant, to))?;
        let entry = entry
            .spending((giver, moving.given()))
            .in_phase(Phase::Moving(moving.given_by(load.asked())));
        Ok((batch, entry))
    }

    /// Leads the space of `entry` on, which the shard that is gone was to hold.
    fn staying(self, batch: WriteBatch, entry: Listed) -> Result<WriteBatch, Unlistable> {
        let opened = entry.opened();
        let is_now = self.is_now(&entry)?;
        let is_here = is_now && matches!(self.has, Has::Here(_));
        let is_left = is_here || is_now && self.has == Has::Leaving;
        let erase = Errand::Erase(self.tenant);
        let (batch, entry) = match entry.phase() {
            Phase::Moving(moving) => {
                let batch = batch.delete(Errand::key(self.from, moving.given()));
                let giver = if is_left { Giver::Has } else { Giver::Lacks };
                return self.leaving(batch, entry, Asking::new(moving, giver));
            }
            Phase::Asking(asking) => {
                let giver = if is_left {
                    asking.giver()
                } else {
                    Giver::Lacks
                };
                return self.leaving(batch, entry, Asking::new(asking.moving(), giver));
            }
            Phase::Erasing(place) => {
                let batch = batch.delete(Errand::key(self.from, place));
                let phase = Phase::Erasing(self.load.asked());
                (
                    self.anew(batch, (opened, &erase))?,
                    entry.on(self.asked()).in_phase(phase),
                )
            }
            Phase::Open if is_here => {
                let (batch, place) = self.keeping(batch, opened)?;
                (batch, entry.on((self.heir.shard(), place)))
            }
            Phase::Open | Phase::Recalling(_) | Phase::Lost => {
                let first = self.errand(opened)?;
                let is_anew = !is_now && matches!(first, Errand::Open(..));
                let (errand, phase) = if is_anew {
                    (first, Phase::Open)
                } else {
                    (erase, Phase::Lost)
                };
                let batch = self.anew(batch, (opened, &errand))?;
                (batch, entry.on(self.asked()).in_phase(phase))
            }
        };
        entry.list(batch, self.tenant)
    }

    /// Leads the space of `entry` on, which was leaving as `asking` tells: the shard it
    /// goes to is to say whether it came.
    fn leaving(
        self,
        batch: WriteBatch,
        entry: Listed,
        asking: Asking,
    ) -> Result<WriteBatch, Unlistable> {
        let (moving, opened) = (asking.moving(), entry.opened());
        let (batch, place) = match asking.giver() {
            Giver::Has => self.keeping(batch, opened)?,
            Giver::Lacks => {
                let erase = Errand::Erase(self.tenant);
                (self.anew(batch, (opened, &erase))?, self.load.asked())
            }
        };
        let to = moving.to();
        let taker = Load::holding(self.kv, to)?.less();
        let by = Move::new(moving.number(), self.heir.shard());
        let expect = errand(self.kv, (to, moving.expected()))?;
        let expect = expect.ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
        let batch = taker.ask(batch, to, &expecting(expect, by))?;
        let entry = entry
            .on((self.heir.shard(), place))
            .spending((to, moving.expected()));
        // It is asked to give the space once the other says that it has it not.
        let moving = moving.given_by(place).on_to(to, taker.asked());
        let asking = Asking::new(moving, asking.giver());
        entry
            .in_phase(Phase::Asking(asking))
            .list(batch, self.tenant)
    }
}

/// What has a shard expect a space by the move `by`, in place of `errand`, which had
/// it do so of another giver or taker: as it was, if that did.
fn expecting(errand: Errand, by: Move) -> Errand {
    if let Errand::Recall(tenant, _, bygone) = errand {
        Errand::Recall(tenant, by, bygone)
    } else {
        Errand::Expect(errand.tenant(), by)
    }
}

/// Notes where `tenant` is, of `entry`, of which it is asked whether it came as
/// `asking` tells, if `proofs` show what the shard it goes to has of it.
pub(super) fn answered(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    tenant: Tenant,
    (entry, asking): (Listed, Asking),
) -> Result<WriteBatch, Unlistable> {
    let (moving, giver) = (asking.moving(), entry.shard());
    let (to, number) = (moving.to(), moving.number());
    let unproved = || Unlistable::Unproved(tenant);
    let shown = Residence::shown(proofs, to, tenant).map_err(|_| unproved())?;
    let has = Has::from(shown);
    let landed = Residence::shown_landed(proofs, (to, number), tenant);
    if landed.is_none() && has != Has::Awaits(Move::new(number, giver)) {
        return Err(unproved());
    }
    let ends = match (landed, asking.giver()) {
        (Some(since), _) => Some((Phase::Open, since)),
        (None, Giver::Lacks) => Some((Phase::Lost, proofs.now())),
        (None, Giver::Has) => None,
    };
    if let Some(end) = ends {
        return entry.land(kv, WriteBatch::new(), (tenant, moving), end);
    }
    let load = Load::holding(kv, giver)?;
    let give = Errand::Give(tenant, Move::new(number, to));
    let batch = load.ask(WriteBatch::new(), giver, &give)?;
    let phase = Phase::Moving(moving.given_by(load.asked()));
    entry.in_phase(phase).list(batch, tenant)
}

/// Has `shard`, which goes on in place of another, erase what it has of `tenant`,
/// if `proofs` show that it has any once it ran all it was asked, and the
/// directory in `kv` knows of nothing there.
pub(super) fn clear(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (shard, tenant): (ShardId, Tenant),
) -> Result<WriteBatch, Unlistable> {
    let clean = || Unlistable::Clean(shard, tenant);
    if heirs::before(kv, shard)?.is_none() {
        return Err(clean());
    }
    let load = Load::of(kv, shard)?.ok_or(Unlistable::Unshared(shard))?;
    let is_there = match settled(kv, tenant) {
        Ok(entry) => entry.shards().any(|one| one == shard),
        Err(Unlistable::Unlisted(_)) => false,
        Err(unsettled) => return Err(unsettled),
    };
    let shown = Residence::shown(proofs, shard, tenant);
    let has = shown.map_err(|_| clean())?.is_some();
    let ran = Errand::shown_run(proofs, shard).unwrap_or(0);
    if is_there || !has || ran != load.asked() {
        return Err(clean());
    }
    let batch = heirs::unclear(kv, WriteBatch::new(), shard)?;
    let batch = batch.put(heirs::clearing(shard), ran.to_le_bytes());
    load.ask(batch, shard, &Errand::Erase(tenant))
}
