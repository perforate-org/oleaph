//! What a directory records of a space: whose it is, where, and what it waits
//! for.

use std::fmt;
use std::io::{self, Write};

use oleaph_bft::{Errand, Move, Tenant};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, FieldedState, WriteBatch};

use super::load::{Asked, Load, errand};
use super::{SHARED, Unlistable, held, numbered, recalling};
use crate::{SpaceName, whole};

pub(super) const ENTRIES: &[u8] = b"tenants/entry/";
pub(super) const PENDING: &[u8] = b"tenants/pending/";

/// The key of what the directory records of `tenant`.
pub(super) fn key(tenant: Tenant) -> Vec<u8> {
    numbered(ENTRIES, tenant.get())
}

/// The key that says that the directory waits for something of `tenant`.
pub(super) fn pending(tenant: Tenant) -> Vec<u8> {
    numbered(PENDING, tenant.get())
}

/// How far a space that shares a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Phase {
    /// Its shard holds it, or is to open it.
    Open,
    /// Its shard is to give it to another, or did, and it is not known here
    /// yet that it arrived.
    Moving(Moving),
    /// Its shard holds it, and another is taking what it held at a moment gone
    /// by, which takes its place then.
    Recalling(Recalling),
    /// Its shard is to erase it, by its errand at this place.
    Erasing(u64),
    /// The shard that was to give it to another is gone. That other one is to
    /// say whether it came by then; until it does, the space may be there or
    /// where another goes on in place of the first, which is its shard now.
    Asking(Asking),
    /// The shard it was on is gone, and the one that goes on in place of that
    /// has none of it: it came there since the moment it was taken back to. Its
    /// owner can have it erased.
    Lost,
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("open"),
            Self::Moving(moving) => write!(f, "moving to {}", moving.to()),
            Self::Recalling(recalling) => write!(f, "coming back at {}", recalling.to()),
            Self::Erasing(_) => f.write_str("erasing"),
            Self::Asking(asking) => write!(f, "asked for at {}", asking.moving().to()),
            Self::Lost => f.write_str("lost"),
        }
    }
}

/// A move of a space whose giver is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asking {
    moving: Moving,
    giver: Giver,
}

impl Asking {
    pub(super) const fn new(moving: Moving, giver: Giver) -> Self {
        Self { moving, giver }
    }

    /// The move.
    #[must_use]
    pub const fn moving(self) -> Moving {
        self.moving
    }

    /// Whether the shard that goes on in place of the giver has the space.
    pub(super) const fn giver(self) -> Giver {
        self.giver
    }
}

/// Whether a shard that goes on in place of another has a space, to give
/// it in place of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Giver {
    /// It has.
    Has,
    /// It has not, or what it has is of before the space last came there.
    Lacks,
}

/// A move of a space that is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moving {
    /// Its number, and the shard it is to.
    to: Move,
    /// The place of the errand to give it.
    given: u64,
    /// The place, on the shard it is to, of the errand to expect it.
    expected: u64,
}

impl Moving {
    /// The move `to`, whose giver is to give it by its errand at `given`, and
    /// whose taker to expect it by its own at `expected`.
    pub(super) const fn new(to: Move, given: u64, expected: u64) -> Self {
        Self {
            to,
            given,
            expected,
        }
    }

    /// Its number.
    pub(super) const fn number(self) -> u64 {
        self.to.number()
    }

    /// The same, whose giver is to give it by its errand at `place`.
    pub(super) const fn given_by(self, place: u64) -> Self {
        Self {
            given: place,
            ..self
        }
    }

    /// The same, but to `shard`, which is to expect it by its errand at `place`.
    pub(super) const fn on_to(self, shard: ShardId, place: u64) -> Self {
        Self {
            to: Move::new(self.to.number(), shard),
            expected: place,
            ..self
        }
    }

    /// The shard that is to hold the space.
    #[must_use]
    pub const fn to(self) -> ShardId {
        self.to.other()
    }

    /// The place of the errand of the shard it is on to give it.
    #[must_use]
    pub const fn given(self) -> u64 {
        self.given
    }

    /// The place of the errand of the shard it is to to expect it.
    #[must_use]
    pub const fn expected(self) -> u64 {
        self.expected
    }

    /// Writes the move, then the places, `u64` each.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.to.encode(out)?;
        out.write_all(&self.given.to_le_bytes())?;
        out.write_all(&self.expected.to_le_bytes())
    }

    /// Reads what [`Moving::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            to: Move::decode(reader)?,
            given: reader.read()?,
            expected: reader.read()?,
        })
    }
}

/// A space that is brought back as it was, before it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recalling {
    /// The number of the move that is to come, and the shard it is to.
    to: Move,
    /// The place, on that shard, of the errand to take what the space held.
    expected: u64,
}

impl Recalling {
    /// That which `to` is to end, by the errand at `expected` of the shard it is
    /// to.
    pub(super) const fn new(to: Move, expected: u64) -> Self {
        Self { to, expected }
    }

    /// The number of the move.
    pub(super) const fn number(self) -> u64 {
        self.to.number()
    }

    /// The shard that takes what the space held.
    #[must_use]
    pub const fn to(self) -> ShardId {
        self.to.other()
    }

    /// The errand of that shard to take it.
    #[must_use]
    pub const fn asked(self) -> (ShardId, u64) {
        (self.to.other(), self.expected)
    }

    /// Writes the move, then the place, `u64`.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.to.encode(out)?;
        out.write_all(&self.expected.to_le_bytes())
    }

    /// Reads what [`Recalling::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(Move::decode(reader)?, reader.read()?))
    }
}

/// A space that shares a shard, as the directory records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    name: SpaceName,
    owner: Principal,
    shard: ShardId,
    /// The place of the errand that opened it.
    opened: u64,
    phase: Phase,
    /// The errand by which a shard it moved from is to erase its copy.
    copy: Option<Asked>,
    /// Errands about it that nothing waits for any more, though their shard may
    /// be yet to run them: they go once that ran the last it is asked, to
    /// erase the space.
    spent: Vec<Asked>,
}

impl Listed {
    /// The space `name` of `owner`, which `shard` is to open by its errand at
    /// `place`.
    pub(super) const fn opening(name: SpaceName, owner: Principal, (shard, place): Asked) -> Self {
        Self {
            name,
            owner,
            shard,
            opened: place,
            phase: Phase::Open,
            copy: None,
            spent: Vec::new(),
        }
    }

    /// The same, as far as `phase`.
    pub(super) fn in_phase(self, phase: Phase) -> Self {
        Self { phase, ..self }
    }

    /// The same, but on `shard`, which holds it by its errand at `place`.
    pub(super) fn on(self, (shard, place): Asked) -> Self {
        Self {
            shard,
            opened: place,
            ..self
        }
    }

    /// The same, but that a shard is to erase its copy by the errand `copy`,
    /// or that there is none.
    pub(super) fn copied(self, copy: Option<Asked>) -> Self {
        Self { copy, ..self }
    }

    /// The errand by which a shard it moved from is to erase its copy, if there
    /// is one.
    pub(super) const fn copy(&self) -> Option<Asked> {
        self.copy
    }

    /// The same, for which nothing waits for `errand` any more.
    pub(super) fn spending(mut self, errand: Asked) -> Self {
        self.spent.push(errand);
        self
    }

    /// The same without the errands of `shard` that nothing waits for, and those.
    pub(super) fn unspent(mut self, shard: ShardId) -> (Self, Vec<Asked>) {
        let spent = std::mem::take(&mut self.spent);
        let (gone, left) = spent.into_iter().partition(|(of, _)| *of == shard);
        (
            Self {
                spent: left,
                ..self
            },
            gone,
        )
    }

    /// The move it is on, if it is, also while it is asked whether it came.
    #[must_use]
    pub const fn on_its_way(&self) -> Option<Moving> {
        match self.phase {
            Phase::Moving(moving) => Some(moving),
            Phase::Asking(asking) => Some(asking.moving()),
            Phase::Open | Phase::Recalling(_) | Phase::Erasing(_) | Phase::Lost => None,
        }
    }

    /// The shard that it goes to, if it does, also while that is to take what it
    /// once held.
    #[must_use]
    pub const fn goes_to(&self) -> Option<ShardId> {
        match (self.on_its_way(), self.phase) {
            (Some(moving), _) => Some(moving.to()),
            (None, Phase::Recalling(recalling)) => Some(recalling.to()),
            (None, _) => None,
        }
    }

    /// The shards that it left a copy on, goes to, and is on, in that order.
    pub(super) fn shards(&self) -> impl Iterator<Item = ShardId> + use<> {
        let copy = self.copy.map(|(shard, _)| shard);
        [copy, self.goes_to(), Some(self.shard)]
            .into_iter()
            .flatten()
    }

    /// What `kv` records of `tenant`, if the directory lists it.
    pub(super) fn of(kv: &FieldedState, tenant: Tenant) -> Result<Option<Self>, Unlistable> {
        held(kv, &key(tenant), Self::decode)
    }

    /// `batch`, which also records this of `tenant`, and whether the directory
    /// [waits for](Self::awaits) anything of it.
    pub(super) fn list(&self, batch: WriteBatch, tenant: Tenant) -> Result<WriteBatch, Unlistable> {
        let batch = if self.awaits(tenant).is_some() {
            batch.put(pending(tenant), Vec::new())
        } else {
            batch.delete(pending(tenant))
        };
        let mut bytes = Vec::new();
        self.encode(&mut bytes).map_err(|_| Unlistable::Exhausted)?;
        Ok(batch.put(key(tenant), bytes))
    }

    /// `batch`, which also lists `tenant`, which this is of, where it came by
    /// `moving` by the moment `at`, or was lost, as `phase` tells, and has the shard it came from
    /// erase what it kept, and do so before it could be to expect it again. One
    /// that is gone is asked nothing: the one that goes on in place of it erases
    /// what it has once the space is [led on](super::adopting::adopt) from there.
    pub(super) fn land(
        self,
        kv: &FieldedState,
        batch: WriteBatch,
        (tenant, moving): (Tenant, Moving),
        (phase, at): (Phase, Deadline),
    ) -> Result<WriteBatch, Unlistable> {
        let (from, opened) = (self.shard, self.opened);
        let taker = (moving.to(), moving.expected());
        let batch = recalling::unlisted(kv, batch, taker)?;
        let batch = recalling::left(kv, batch, (tenant, from), at)?;
        let is_told = matches!(errand(kv, (from, opened))?, Some(Errand::Erase(_)));
        let (batch, copy) = match Load::of(kv, from)?.map(Load::less) {
            None => (batch, opened),
            Some(load) if is_told => {
                let load = load.to_bytes();
                (batch.put(numbered(SHARED, from.get()), load), opened)
            }
            Some(load) => {
                let erase = Errand::Erase(tenant);
                (load.ask(batch, from, &erase)?, load.asked())
            }
        };
        // It may be yet to run them, if it had the space on its way before.
        let entry = self
            .spending((from, opened))
            .spending((from, moving.given()))
            .on(taker)
            .in_phase(phase)
            .copied(Some((from, copy)));
        entry.list(batch, tenant)
    }

    /// The name it goes by.
    #[must_use]
    pub const fn name(&self) -> &SpaceName {
        &self.name
    }

    /// Whose it is.
    #[must_use]
    pub const fn owner(&self) -> Principal {
        self.owner
    }

    /// The shard that holds it.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The place of the errand by which its shard opened it, or expected it
    /// when it moved there: it is there once the shard ran more.
    #[must_use]
    pub const fn opened(&self) -> u64 {
        self.opened
    }

    /// Reads the value under [`Tenants::entry_key`](super::Tenants::entry_key).
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        whole(bytes, Self::decode)
    }

    /// That it, which this is of, is neither moving nor being erased.
    pub(super) const fn stays(&self, tenant: Tenant) -> Result<(), Unlistable> {
        match self.phase {
            Phase::Open => Ok(()),
            Phase::Moving(_) | Phase::Asking(_) => Err(Unlistable::Moving(tenant)),
            Phase::Recalling(_) => Err(Unlistable::Recalling(tenant)),
            Phase::Lost => Err(Unlistable::Lost(tenant)),
            Phase::Erasing(_) => Err(Unlistable::Erasing(tenant)),
        }
    }

    /// How far it is.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// What the directory waits for of `tenant`, which this is of: a proof of
    /// what this shard holds under this key, for an [`Ask::Learn`](super::Ask::Learn) to bring.
    /// `None` when it waits for nothing.
    #[must_use]
    pub fn awaits(&self, tenant: Tenant) -> Option<(ShardId, Vec<u8>)> {
        let count = Errand::COUNT.to_vec();
        if let Some((shard, _)) = self.copy {
            return Some((shard, count));
        }
        match self.phase {
            Phase::Moving(moving) => Some((moving.to(), tenant.record())),
            Phase::Recalling(recalling) => Some((recalling.to(), tenant.record())),
            Phase::Asking(asking) => Some((asking.moving().to(), tenant.record())),
            Phase::Erasing(_) => Some((self.shard, count)),
            Phase::Open | Phase::Lost => None,
        }
    }

    /// The name and the owner with their lengths, the shard and the place of
    /// the errand that opened it, `u64` each, the phase: 0 open, 1 erasing
    /// and the place of that errand, `u64`, 2 moving and the move, 3 asking a
    /// shard whether it came by the move, or 4 the same though the giver has it
    /// not, 5 lost, or 6 brought back, the move that is to come and the place of
    /// the errand to take what it held, `u64`; then 0, or 1, the shard it moved from and the place of the
    /// errand to erase it there, `u64` each; then how many errands nothing waits
    /// for, `u32`, and those, likewise.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        put_bytes(out, self.owner.as_bytes())?;
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.opened.to_le_bytes())?;
        match self.phase {
            Phase::Open => out.write_all(&[0]),
            Phase::Erasing(place) => {
                out.write_all(&[1])?;
                out.write_all(&place.to_le_bytes())
            }
            Phase::Moving(moving) => {
                out.write_all(&[2])?;
                moving.encode(out)
            }
            Phase::Asking(asking) => {
                out.write_all(&[match asking.giver() {
                    Giver::Has => 3,
                    Giver::Lacks => 4,
                }])?;
                asking.moving().encode(out)
            }
            Phase::Lost => out.write_all(&[5]),
            Phase::Recalling(recalling) => {
                out.write_all(&[6])?;
                recalling.encode(out)
            }
        }?;
        match self.copy {
            None => out.write_all(&[0]),
            Some(erase) => {
                out.write_all(&[1])?;
                put_asked(out, erase)
            }
        }?;
        let count = u32::try_from(self.spent.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.spent
            .iter()
            .try_for_each(|asked| put_asked(out, *asked))
    }

    /// Reads what [`Listed::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: SpaceName::from_bytes(reader.bytes()?)?,
            owner: Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?,
            shard: ShardId::new(reader.read()?),
            opened: reader.read()?,
            phase: match reader.read::<u8>()? {
                0 => Phase::Open,
                1 => Phase::Erasing(reader.read()?),
                2 => Phase::Moving(Moving::decode(reader)?),
                3 => Phase::Asking(Asking::new(Moving::decode(reader)?, Giver::Has)),
                4 => Phase::Asking(Asking::new(Moving::decode(reader)?, Giver::Lacks)),
                5 => Phase::Lost,
                6 => Phase::Recalling(Recalling::decode(reader)?),
                tag => return Err(DecodeError::Tag(tag)),
            },
            copy: match reader.read::<u8>()? {
                0 => None,
                1 => Some(asked(reader)?),
                tag => return Err(DecodeError::Tag(tag)),
            },
            spent: {
                let count = reader.read::<u32>()?;
                let spent = (0..count).map(|_| asked(reader));
                spent.collect::<Result<_, _>>()?
            },
        })
    }
}

/// Writes the id of the shard and the place of `asked`, `u64` each.
fn put_asked(out: &mut dyn Write, (shard, place): Asked) -> io::Result<()> {
    out.write_all(&shard.get().to_le_bytes())?;
    out.write_all(&place.to_le_bytes())
}

/// Reads what [`put_asked`] wrote.
fn asked(reader: &mut Reader<'_>) -> Result<Asked, DecodeError> {
    Ok((ShardId::new(reader.read()?), reader.read()?))
}
