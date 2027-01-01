//! How loaded a shard of a directory is, by what it was asked and proved.

use std::ops::Bound;

use oleaph_bft::{Burden, Errand, Tenant};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, WriteBatch};

use super::door::Door;
use super::{ROOMY, SETTLES, SHARED, Taking, Unlistable, held, next, numbered, shard_of};
use crate::whole;

/// An errand of a shard: which one's, and its place.
pub(super) type Asked = (ShardId, u64);

/// A shard that takes spaces: how many errands it was asked, how many
/// spaces it has, the last minute that says nothing of how busy it is
/// with those, as one came or went, how many bytes of its room are
/// [pledged](super::emptying) by then, and whether it is busy or full, as it
/// proved of the minute `weighed`, is to be empty, or whose alone it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Load {
    asked: u64,
    held: u64,
    settles: u64,
    pledged: u64,
    weighed: u64,
    door: Door,
}

impl Load {
    /// How loaded `shard` is, if it takes spaces.
    pub(super) fn of(kv: &FieldedState, shard: ShardId) -> Result<Option<Self>, Unlistable> {
        held(kv, &numbered(SHARED, shard.get()), Self::decode)
    }

    /// How loaded `shard` is, which holds a space and so takes some.
    pub(super) fn holding(kv: &FieldedState, shard: ShardId) -> Result<Self, Unlistable> {
        Self::of(kv, shard)?.ok_or(Unlistable::Unreadable(DecodeError::Invalid))
    }

    /// How loaded each shard is that takes spaces, by their ids.
    pub(super) fn all(kv: &FieldedState) -> Result<Vec<(ShardId, Self)>, Unlistable> {
        let (first, last) = (numbered(SHARED, 0), numbered(SHARED, u64::MAX));
        let records = kv.range(Bound::Included(&first), Bound::Included(&last));
        let loads = records.map(|record| {
            let (key, bytes) = record?;
            let load = whole(&bytes, Self::decode).map_err(Unlistable::Unreadable)?;
            Ok((shard_of(&key, SHARED)?, load))
        });
        loads.collect()
    }

    /// Where the next space opens: the shard that has the fewest, the first
    /// of them, of those that are neither busy nor full, or else of the busy
    /// ones. How many a shard has is known here to the last; what the shards
    /// carry is told late, and all that open in between would go to the one
    /// that had carried the least. It is another than `but`.
    pub(super) fn emptiest(
        kv: &FieldedState,
        but: Option<ShardId>,
    ) -> Result<(ShardId, Self), Unlistable> {
        let mut loads = Self::all(kv)?;
        loads.retain(|(shard, load)| load.taking() == Taking::Any && Some(*shard) != but);
        let none = if loads.is_empty() {
            Unlistable::Homeless
        } else {
            Unlistable::Crowded
        };
        let roomy = loads
            .into_iter()
            .filter(|(_, load)| load.door() != Door::Full);
        roomy
            .min_by_key(|(_, load)| (load.door(), load.held()))
            .ok_or(none)
    }

    /// How many errands the shard was asked: the place of the next.
    pub(super) const fn asked(self) -> u64 {
        self.asked
    }

    /// How many spaces it has.
    pub(super) const fn held(self) -> u64 {
        self.held
    }

    /// Whether it lets spaces in.
    pub(super) const fn door(self) -> Door {
        self.door
    }

    /// The last minute that says nothing of how busy it is.
    pub(super) const fn settles(self) -> u64 {
        self.settles
    }

    /// What it is of the shard that goes on in place of this one, as it was
    /// once it ran `ran` errands, before any space is led there.
    pub(super) const fn from(self, ran: u64) -> Self {
        Self {
            asked: ran,
            held: 0,
            ..self
        }
    }

    pub(super) fn to_bytes(self) -> Vec<u8> {
        let counts = [
            self.asked,
            self.held,
            self.settles,
            self.pledged,
            self.weighed,
        ];
        let mut bytes = counts.map(u64::to_le_bytes).concat();
        self.door.put(&mut bytes);
        bytes
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            asked: reader.read()?,
            held: reader.read()?,
            settles: reader.read()?,
            pledged: reader.read()?,
            weighed: reader.read()?,
            door: Door::decode(reader)?,
        })
    }

    /// The same, once it proved to carry `burden`; `None` when that says
    /// nothing new, or is of before what it proved last.
    pub(super) fn carrying(self, burden: Burden) -> Option<Self> {
        let door = self.door.after(burden);
        let is_news = door != self.door && burden.minute() > self.weighed;
        is_news.then_some(Self {
            weighed: burden.minute(),
            door,
            ..self
        })
    }

    /// The same, which no word of a minute up to `minute` relieves.
    pub(super) const fn settling(self, minute: u64) -> Self {
        Self {
            settles: minute,
            pledged: 0,
            ..self
        }
    }

    /// Whose spaces the shard takes.
    pub(super) const fn taking(self) -> Taking {
        self.door.taking()
    }

    /// The same, of a shard that carries `roomy`, once room on it is pledged
    /// to a space that holds `bytes` on a shard that carries `giver`. `None`
    /// when there is not ample room, or `roomy` may not tell of all that went
    /// there before, or the shard does not take any space.
    pub(super) fn pledging(self, roomy: Burden, (bytes, giver): (u64, Burden)) -> Option<Self> {
        let until = roomy.minute().saturating_add(SETTLES);
        let before = if roomy.minute() > self.settles {
            0
        } else if self.pledged > 0 && until >= self.settles {
            self.pledged
        } else {
            return None;
        };
        let pledged = before.saturating_add(bytes.max(1));
        let is_ample = !roomy.with(pledged, giver).is_filled(ROOMY);
        (is_ample && self.taking() == Taking::Any).then_some(Self {
            settles: until,
            pledged,
            ..self
        })
    }

    /// The one the shard is reserved for, if it is.
    pub(super) const fn only(self) -> Option<Tenant> {
        match self.taking() {
            Taking::Only(tenant) => Some(tenant),
            Taking::Any | Taking::Nothing => None,
        }
    }

    /// The same, of a shard whose `door` that is.
    pub(super) const fn behind(self, door: Door) -> Self {
        Self { door, ..self }
    }

    /// The same, with a space more.
    pub(super) fn more(self) -> Result<Self, Unlistable> {
        let held = next(self.held)?;
        Ok(Self { held, ..self })
    }

    /// The same, with a space less.
    pub(super) const fn less(self) -> Self {
        Self {
            held: self.held.saturating_sub(1),
            ..self
        }
    }

    /// The same, once the shard was asked `errand`.
    pub(super) fn after(self, errand: &Errand) -> Result<Self, Unlistable> {
        let with = if matches!(
            errand,
            Errand::Open(..) | Errand::Expect(..) | Errand::Recall(..)
        ) {
            self.more()?
        } else {
            self
        };
        Ok(Self {
            asked: next(self.asked)?,
            ..with
        })
    }

    /// `batch`, which also asks the errand after those `shard` was asked.
    pub(super) fn ask(
        self,
        batch: WriteBatch,
        shard: ShardId,
        errand: &Errand,
    ) -> Result<WriteBatch, Unlistable> {
        let after = self.after(errand)?;
        let batch = batch.put(numbered(SHARED, shard.get()), after.to_bytes());
        asking(batch, (shard, self.asked), errand)
    }
}

/// `batch`, which also has the shard of `asked` run `errand` at that place.
pub(super) fn asking(
    batch: WriteBatch,
    (shard, place): Asked,
    errand: &Errand,
) -> Result<WriteBatch, Unlistable> {
    let mut bytes = Vec::new();
    errand
        .encode(&mut bytes)
        .map_err(|_| Unlistable::Exhausted)?;
    Ok(batch.put(Errand::key(shard, place), bytes))
}

/// The errand that `asked` tells of, if `kv` holds one.
pub(super) fn errand(
    kv: &FieldedState,
    (shard, place): Asked,
) -> Result<Option<Errand>, Unlistable> {
    held(kv, &Errand::key(shard, place), Errand::decode)
}

/// `batch`, which also forgets `errands`, which their shards ran.
pub(super) fn unasking(batch: WriteBatch, errands: &[Asked]) -> WriteBatch {
    errands.iter().fold(batch, |batch, (shard, place)| {
        batch.delete(Errand::key(*shard, *place))
    })
}
