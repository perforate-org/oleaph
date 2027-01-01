//! A move of a space from one shard to another, and where the space has been.

use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::wire::{put_count, read_count};

/// How long it is known that a space left a shard: as long as nodes keep what
/// its apps logged there.
const KNOWN: Duration = Duration::from_secs(7 * 86_400);

/// The most shards that a space is known to have left.
const MOST: usize = 8;

/// A move of a space, as one of its two shards knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    number: u64,
    other: ShardId,
}

impl Move {
    /// The directory's move `number`, of which `other` is the other shard.
    /// No two moves have the same number, and none has zero.
    #[must_use]
    pub const fn new(number: u64, other: ShardId) -> Self {
        Self { number, other }
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.number
    }

    /// The other shard.
    #[must_use]
    pub const fn other(self) -> ShardId {
        self.other
    }

    /// Writes its number, then the other shard's id, `u64` each.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.number.to_le_bytes())?;
        out.write_all(&self.other.get().to_le_bytes())
    }

    /// Reads what [`Move::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            number: reader.read()?,
            other: ShardId::new(reader.read()?),
        })
    }
}

/// The shards that a space left lately, and in which second of the clock of
/// the shard that it went to, the last at the end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trace(Vec<(ShardId, u64)>);

impl Trace {
    /// The shards that the space left within a week before `second`.
    pub fn lately(&self, second: u64) -> impl Iterator<Item = ShardId> + '_ {
        let known = KNOWN.as_secs();
        let lately = move |(_, left): &&(ShardId, u64)| second.saturating_sub(*left) < known;
        self.0.iter().filter(lately).map(|(shard, _)| *shard)
    }

    /// From when on, by the clock of the shard that the space went to last, it
    /// was there for sure.
    pub(super) fn since(&self) -> Option<Deadline> {
        self.last(1)
    }

    /// The last moment as which the space was where it was before, by the same
    /// clock: [as](super::Bygone::begun) the second in which it came began.
    #[must_use]
    pub fn before(&self) -> Option<Deadline> {
        self.last(0)
    }

    /// When the second began that is `later` ones after that in which the space went
    /// where it is.
    fn last(&self, later: u64) -> Option<Deadline> {
        let (_, second) = self.0.last()?;
        let began = second.saturating_add(later).saturating_mul(1000);
        Some(Deadline::from_millis(began))
    }

    /// The same, once the space went from `left` to `here` in `second`.
    pub(super) fn on(&self, (left, here): (ShardId, ShardId), second: u64) -> Self {
        let others = self.lately(second).collect::<Vec<_>>();
        let mut trace = self.0.clone();
        trace.retain(|(shard, _)| others.contains(shard) && ![left, here].contains(shard));
        trace.push((left, second));
        let over = trace.len().saturating_sub(MOST);
        Self(trace.split_off(over))
    }

    /// Writes how many there are, `u32`, then each shard's id and the second,
    /// `u64` each.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|(shard, second)| {
            out.write_all(&shard.get().to_le_bytes())?;
            out.write_all(&second.to_le_bytes())
        })
    }

    /// Reads what [`Trace::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = read_count(reader)?;
        let left = (0..count).map(|_| Ok((ShardId::new(reader.read()?), reader.read()?)));
        left.collect::<Result<_, _>>().map(Self)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_shard::ShardId;
    use oleaph_storage::Deadline;

    use super::{MOST, Trace};

    fn lately(trace: &Trace, second: u64) -> Vec<u64> {
        trace.lately(second).map(ShardId::get).collect()
    }

    fn on(trace: &Trace, (left, here): (u64, u64), second: u64) -> Trace {
        trace.on((ShardId::new(left), ShardId::new(here)), second)
    }

    #[test]
    fn a_space_is_known_to_have_left_a_shard_for_a_week() {
        let week = 604_800;
        let first = on(&Trace::default(), (1, 2), 100);
        assert_eq!(lately(&first, 99), [1], "clocks differ");
        assert_eq!(lately(&first, 99 + week), [1]);
        assert_eq!(lately(&first, 100 + week), [0; 0]);
        let second = on(&first, (2, 3), 99 + week);
        assert_eq!(lately(&second, 99 + week), [1, 2]);
        let third = on(&second, (3, 4), 100 + week);
        assert_eq!(third.0.len(), 2, "it forgets the first");
        assert_eq!(lately(&third, 100 + week), [2, 3]);
    }

    #[test]
    fn a_space_came_within_the_second_of_its_last_move() {
        let trace = on(&Trace::default(), (1, 2), 5);
        let trace = on(&trace, (2, 3), 7);
        let millis = |at: Option<Deadline>| at.map(Deadline::millis);
        assert_eq!(millis(trace.before()), Some(7000), "it was on 2 by then");
        assert_eq!(millis(trace.since()), Some(8000), "and on 3");
        assert_eq!(Trace::default().before(), None, "it never moved");
    }

    #[test]
    fn a_shard_that_a_space_is_back_on_it_did_not_leave() {
        let there = on(&Trace::default(), (1, 2), 5);
        let back = on(&there, (2, 1), 6);
        assert_eq!(lately(&back, 6), [2]);
        assert_eq!(lately(&on(&back, (1, 2), 7), 7), [1]);
    }

    #[test]
    fn the_last_few_are_known() {
        let mut trace = Trace::default();
        for shard in 0..=8 {
            trace = on(&trace, (shard, shard + 1), 5);
        }
        assert_eq!(lately(&trace, 5), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(trace.0.len(), MOST);
        let mut out = Vec::new();
        trace.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Trace::decode(&mut reader).unwrap(), trace);
        reader.finish().unwrap();
        assert!(Trace::decode(&mut Reader::new(&out[..out.len() - 1])).is_err());
    }
}
