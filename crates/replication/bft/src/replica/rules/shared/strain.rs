//! How busy a shard that many spaces share was, a minute at a time: what
//! its directory moves a space to another by.
//!
//! What counts is what the spaces used past their shares. A share is
//! there for its space whatever the others do; the allowance past them is
//! what they compete for.
//!
//! It says what they hold, too, which its directory goes by when it opens one.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use super::super::Proofs;
use super::tenant::{SPARE_USED, Tenant};
use super::usage::{Growth, Spent};
use crate::view::Time;

/// The seconds in a minute.
const MINUTE: u64 = 60;

/// The nanoseconds in a minute.
const NANOS: u64 = MINUTE * 1_000_000_000;

/// The minute `second` of a shard's clock is in.
pub(super) fn minute(second: u64) -> u64 {
    second.checked_div(MINUTE).unwrap_or_default()
}

/// What the spaces of a shard used past their shares in a minute.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Strain {
    units: u64,
    /// The one that used the most, and how much.
    most: Option<(Tenant, u64)>,
}

impl Strain {
    /// What all of them used.
    #[must_use]
    pub const fn units(self) -> u64 {
        self.units
    }

    /// The space that used the most, and how much of it.
    #[must_use]
    pub const fn most(self) -> Option<(Tenant, u64)> {
        self.most
    }

    /// Writes the units, `u64`, then 0, or 1, the number of the space
    /// that used the most and its units, `u64` each.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.units.to_le_bytes())?;
        let Some((tenant, units)) = self.most else {
            return out.write_all(&[0]);
        };
        out.write_all(&[1])?;
        out.write_all(&tenant.get().to_le_bytes())?;
        out.write_all(&units.to_le_bytes())
    }

    /// Reads what [`Strain::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            units: reader.read()?,
            most: match reader.read::<u8>()? {
                0 => None,
                1 => Some((Tenant::new(reader.read()?), reader.read()?)),
                tag => return Err(DecodeError::Tag(tag)),
            },
        })
    }
}

/// What a shard that spaces share says of what it carries for them all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Burden {
    minute: u64,
    strain: Strain,
    /// The units they might have used in the minute.
    allowed: u64,
    room: Room,
}

impl Burden {
    /// The key a shard keeps it under, for [`Burden::shown`]: it holds nothing
    /// before a space used any of the shard.
    pub const KEY: &'static [u8] = SPARE_USED;

    /// From which percent of what all spaces may hold on a shard it is
    /// about to be full: its directory moves some away, and what each may hold
    /// shrinks with the room that is left.
    pub const LADEN: u8 = 90;

    /// What `shard` proves of itself. `None` when `proofs` hold no proof of
    /// that shard and of this.
    #[must_use]
    pub fn shown(proofs: &Proofs<'_>, shard: ShardId) -> Option<Self> {
        let (said, held) = proofs.held(shard, Self::KEY)?;
        Self::read(held.as_deref(), said)
    }

    /// The same, of a shard that held `held` under [`Burden::KEY`] when its
    /// clock said `said`. `None` when that does not read.
    #[must_use]
    pub fn read(held: Option<&[u8]>, said: Time) -> Option<Self> {
        let minute = said.get().checked_div(NANOS)?.checked_sub(1)?;
        let Some(bytes) = held else {
            // No space used anything there yet.
            return Some(Self {
                minute,
                ..Self::default()
            });
        };
        let tally = Tally::from_bytes(bytes).ok()?;
        Some(Self {
            minute,
            strain: tally.in_minute(minute),
            allowed: tally.allowed,
            room: tally.room,
        })
    }

    /// From when on what a shard says is of the same minute as at `now`.
    #[must_use]
    pub fn since(now: Time) -> Deadline {
        let into = now.get().checked_rem(NANOS).unwrap_or_default();
        Time::new(now.get().saturating_sub(into)).moment()
    }

    /// The last whole minute before it said so, by its own clock.
    #[must_use]
    pub const fn minute(self) -> u64 {
        self.minute
    }

    /// What its spaces used in that minute.
    #[must_use]
    pub const fn strain(self) -> Strain {
        self.strain
    }

    /// The bytes its spaces hold there, as each is counted those it holds:
    /// what is left of one that moved away, and what came of one on its way,
    /// too.
    #[must_use]
    pub const fn held(self) -> u64 {
        self.room.held
    }

    /// The same, once a space that holds `bytes` left it.
    #[must_use]
    pub const fn without(self, bytes: u64) -> Self {
        let Room { held, most } = self.room;
        let held = held.saturating_sub(bytes);
        Self {
            room: Room { held, most },
            ..self
        }
    }

    /// The same, once a space that holds `bytes` came from a shard that
    /// carries `giver`. One where nothing was ever held does not say how much
    /// may be: then it is taken to be as much as there.
    #[must_use]
    pub const fn with(self, bytes: u64, giver: Self) -> Self {
        let Room { held, most } = self.room;
        let held = held.saturating_add(bytes);
        let most = if most == 0 { giver.room.most } else { most };
        Self {
            room: Room { held, most },
            ..self
        }
    }

    /// Whether they used `percent` of what they might have in that minute, or
    /// more, and anything at all.
    #[must_use]
    pub fn is_strained(self, percent: u8) -> bool {
        reaches(self.strain.units, percent, self.allowed)
    }

    /// Whether what they hold is `percent` of what all of them may, or more,
    /// and anything at all.
    #[must_use]
    pub fn is_filled(self, percent: u8) -> bool {
        reaches(self.room.held, percent, self.room.most)
    }
}

/// Whether `part`, if it is any, is `percent` of `whole` or more.
fn reaches(part: u64, percent: u8, whole: u64) -> bool {
    let (part, whole) = (u128::from(part), u128::from(whole));
    part > 0 && part.saturating_mul(100) >= whole.saturating_mul(percent.into())
}

/// What the spaces of a shard hold there, and how much that may be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Room {
    /// As [`Burden::held`].
    held: u64,
    most: u64,
}

impl Room {
    /// How much a space may hold that may hold `each` where there is room:
    /// of that, as large a part as is left of what there is past
    /// [`Burden::LADEN`].
    fn part(self, each: u64) -> u64 {
        let laden = u128::from(self.most).saturating_mul(Burden::LADEN.into());
        let laden = laden.checked_div(100).unwrap_or_default();
        let last = u128::from(self.most).saturating_sub(laden);
        let left = u128::from(self.most.saturating_sub(self.held)).min(last);
        let part = u128::from(each).saturating_mul(left);
        // No more than `each`, as `left` is no more than `last`.
        let part = part.checked_div(last).unwrap_or_default();
        u64::try_from(part).unwrap_or(each)
    }
}

/// What a shard keeps of what its spaces used past their shares, and of
/// what they hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Tally {
    /// In the last second in which any did.
    second: Spent,
    /// The units they might have used in a minute.
    allowed: u64,
    /// The minute it is as of.
    minute: u64,
    now: Strain,
    /// In the minute before.
    before: Strain,
    room: Room,
}

impl Tally {
    /// As of `second`, when the spaces may use `each` units past their
    /// shares in each.
    pub(super) fn at(self, second: u64, each: u64) -> Self {
        // A clock that stands or goes back begins no minute anew.
        let minute = minute(second).max(self.minute);
        let (before, now) = match minute.checked_sub(self.minute) {
            None | Some(0) => (self.before, self.now),
            Some(1) => (self.now, Strain::default()),
            Some(_) => (Strain::default(), Strain::default()),
        };
        Self {
            second: self.second.at(second),
            allowed: each.saturating_mul(MINUTE),
            minute,
            now,
            before,
            ..self
        }
    }

    /// The same, where they may hold `most` bytes.
    pub(super) const fn within(self, most: u64) -> Self {
        let held = self.room.held;
        Self {
            room: Room { held, most },
            ..self
        }
    }

    /// The same, once what they hold grew by `growth`.
    pub(super) const fn grown(self, growth: Growth) -> Self {
        let Room { held, most } = self.room;
        let held = growth.of(held);
        Self {
            room: Room { held, most },
            ..self
        }
    }

    /// How much a space may hold there now that may hold `each` where there
    /// is room.
    pub(super) fn part(self, each: u64) -> u64 {
        self.room.part(each)
    }

    /// What was used in its second.
    pub(super) const fn second(self) -> Spent {
        self.second
    }

    /// The minute it is as of.
    pub(super) const fn minute(self) -> u64 {
        self.minute
    }

    /// The same, once `tenant` used `units` more, and so `all` in the minute.
    pub(super) fn plus(self, units: u64, (tenant, all): (Tenant, u64)) -> Self {
        let most = self.now.most.filter(|(_, most)| *most >= all);
        let most = most.or_else(|| (all > 0).then_some((tenant, all)));
        Self {
            second: self.second.plus(units),
            now: Strain {
                units: self.now.units.saturating_add(units),
                most,
            },
            ..self
        }
    }

    /// What was used in `minute`, as far as it still tells.
    fn in_minute(self, minute: u64) -> Strain {
        match self.minute.checked_sub(minute) {
            Some(0) => self.now,
            Some(1) => self.before,
            _ => Strain::default(),
        }
    }

    /// Writes what was used in the second, what might be in a minute and the
    /// minute, `u64` each, then what was in it and in the one before, then what
    /// they hold and what they may, `u64` each.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.second.encode(out)?;
        out.write_all(&self.allowed.to_le_bytes())?;
        out.write_all(&self.minute.to_le_bytes())?;
        self.now.encode(out)?;
        self.before.encode(out)?;
        out.write_all(&self.room.held.to_le_bytes())?;
        out.write_all(&self.room.most.to_le_bytes())
    }

    /// Reads all that [`Tally::encode`] wrote.
    pub(super) fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let tally = Self {
            second: Spent::decode(&mut reader)?,
            allowed: reader.read()?,
            minute: reader.read()?,
            now: Strain::decode(&mut reader)?,
            before: Strain::decode(&mut reader)?,
            room: Room {
                held: reader.read()?,
                most: reader.read()?,
            },
        };
        reader.finish()?;
        Ok(tally)
    }
}

#[cfg(test)]
mod tests {
    use super::{Growth, Strain, Tally, Tenant};

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);

    fn strain(units: u64, most: Option<(Tenant, u64)>) -> Strain {
        Strain { units, most }
    }

    #[test]
    fn it_tells_of_the_minute_it_is_in_and_the_one_before() {
        let first = Tally::default().at(60, 3).plus(3, (SHOP, 3));
        let first = first.at(119, 3).plus(2, (GAME, 2)).plus(2, (GAME, 4));
        let busy = strain(7, Some((GAME, 4)));
        assert_eq!(first.allowed, 180);
        assert_eq!(
            [0, 1, 2].map(|at| first.in_minute(at)),
            [Strain::default(), busy, Strain::default()]
        );
        let next = first.at(120, 3).plus(1, (SHOP, 1));
        let little = strain(1, Some((SHOP, 1)));
        assert_eq!([1, 2].map(|at| next.in_minute(at)), [busy, little]);
        let later = next.at(240, 3);
        assert_eq!(
            [2, 3, 4].map(|at| later.in_minute(at)),
            [Strain::default(); 3]
        );
        assert_eq!(next.at(60, 3).minute(), 2, "a clock that goes back");
    }

    //= docs/shared-shards.md#where-spaces-go
    //# by half at 95%, and to nothing at 100%
    #[test]
    fn what_each_may_hold_shrinks_with_the_last_tenth() {
        let part = |held| {
            let tally = Tally::default().within(1000);
            tally.grown(Growth::new(held, 0)).part(200)
        };
        let cases = [(0, 200), (900, 200), (901, 198), (950, 100), (999, 2)];
        for (held, wanted) in cases {
            assert_eq!(part(held), wanted, "{held}");
        }
        assert_eq!([1000, 1001].map(part), [0, 0], "full");
    }

    #[test]
    fn the_first_to_use_as_much_is_the_one_that_used_the_most() {
        let tally = Tally::default().plus(0, (SHOP, 0));
        assert_eq!(tally.now.most(), None, "within its share");
        let tally = tally.plus(3, (GAME, 3)).plus(3, (SHOP, 3));
        assert_eq!((tally.now.units(), tally.now.most()), (6, Some((GAME, 3))));
    }

    #[test]
    fn a_tally_reads_back_as_it_was_written() {
        let one = Tally::default().at(61, 3).plus(3, (SHOP, 3));
        for tally in [Tally::default(), one, one.at(130, 3).plus(1, (GAME, 1))] {
            let mut bytes = Vec::new();
            tally.encode(&mut bytes).unwrap();
            assert_eq!(Tally::from_bytes(&bytes), Ok(tally));
            bytes.push(0);
            assert!(Tally::from_bytes(&bytes).is_err(), "more");
        }
    }
}
