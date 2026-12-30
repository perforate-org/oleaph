//! Which keys were read of late.

use std::hash::{BuildHasher as _, BuildHasherDefault, DefaultHasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The bits of a word of [`Marks`], as a power of two.
const WORD: u32 = 6;
/// The fewest words, and the most: 32 KiB, and 16 MiB.
const FEWEST: usize = 1 << 12;
const MOST: usize = 1 << 21;

/// Marks of the keys read since the last turn, and of those read between
/// that one and the turn before.
///
/// A key has one bit of each by its hash, so a key may seem read when
/// another was. Readers mark at once, side by side, and a mark made twice
/// writes nothing. A copy marks the same until either turns.
#[derive(Debug, Clone)]
pub(super) struct Touches {
    now: Arc<Marks>,
    before: Arc<Marks>,
}

/// Whether a key had been read of late when it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seen {
    First,
    Again,
}

impl Default for Touches {
    fn default() -> Self {
        Self {
            now: Arc::new(Marks::for_keys(0)),
            before: Arc::new(Marks::for_keys(0)),
        }
    }
}

impl Touches {
    /// Notes that `key` is read.
    pub(super) fn touch(&self, key: &[u8]) -> Seen {
        let hash = hash(key);
        if self.now.set(hash) == Seen::Again {
            return Seen::Again;
        }
        self.before.seen(hash)
    }

    /// Whether `key` was read since the turn before the last.
    pub(super) fn seen(&self, key: &[u8]) -> Seen {
        let hash = hash(key);
        match self.now.seen(hash) {
            Seen::Again => Seen::Again,
            Seen::First => self.before.seen(hash),
        }
    }

    /// Turns: forgets what was read before the last turn, and starts
    /// afresh with room to tell about `keys` keys apart.
    pub(super) fn turn(&mut self, keys: usize) {
        self.before = std::mem::replace(&mut self.now, Arc::new(Marks::for_keys(keys)));
    }
}

fn hash(key: &[u8]) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(key)
}

/// A bit for each hash, as many as a power of two of words hold.
#[derive(Debug)]
struct Marks(Box<[AtomicU64]>);

impl Marks {
    /// Marks with some eight bits for each of `keys` keys, as far as
    /// [`FEWEST`] and [`MOST`] go.
    fn for_keys(keys: usize) -> Self {
        let words = (keys >> 3)
            .clamp(FEWEST, MOST)
            .checked_next_power_of_two()
            .unwrap_or(MOST);
        Self((0..words).map(|_| AtomicU64::new(0)).collect())
    }

    /// The word and the bit in it of `hash`.
    fn place(&self, hash: u64) -> Option<(&AtomicU64, u64)> {
        let bit = 1_u64.rotate_left(u32::try_from(hash & 63).unwrap_or(0));
        let word = usize::try_from(hash.wrapping_shr(WORD)).unwrap_or(0);
        let mask = self.0.len().saturating_sub(1);
        Some((self.0.get(word & mask)?, bit))
    }

    fn seen(&self, hash: u64) -> Seen {
        match self.place(hash) {
            Some((word, bit)) if word.load(Ordering::Relaxed) & bit != 0 => Seen::Again,
            _ => Seen::First,
        }
    }

    /// Marks `hash`, and says whether it was.
    fn set(&self, hash: u64) -> Seen {
        let seen = self.seen(hash);
        if seen == Seen::First
            && let Some((word, bit)) = self.place(hash)
        {
            let _before = word.fetch_or(bit, Ordering::Relaxed);
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::{FEWEST, MOST, Marks, Seen, Touches};

    #[test]
    fn a_key_read_is_seen_until_the_second_turn_after() {
        let mut touches = Touches::default();
        assert_eq!(touches.seen(b"a"), Seen::First, "not read");
        assert_eq!(touches.touch(b"a"), Seen::First, "read once");
        assert_eq!(touches.touch(b"a"), Seen::Again, "read twice");
        assert_eq!(touches.seen(b"b"), Seen::First, "another");
        touches.turn(0);
        assert_eq!(touches.seen(b"a"), Seen::Again, "after a turn");
        touches.turn(0);
        assert_eq!(touches.seen(b"a"), Seen::First, "after two");
        assert_eq!(touches.touch(b"a"), Seen::First, "read anew");
        touches.turn(0);
        assert_eq!(touches.touch(b"a"), Seen::Again, "read on both sides");
        assert_eq!(touches.clone().touch(b"c"), Seen::First, "read of a copy");
        assert_eq!(touches.seen(b"c"), Seen::Again, "seen by both");
    }

    /// By chance some two of so many keys share a bit, not a hundred.
    #[test]
    fn few_keys_are_taken_for_another() {
        let touches = Touches::default();
        let keys = 0..1000_u32;
        let mistaken = keys.filter(|key| touches.touch(&key.to_be_bytes()) == Seen::Again);
        assert!(mistaken.count() < 10);
    }

    #[test]
    fn marks_grow_with_the_keys_between_bounds() {
        for (keys, words) in [
            (0, FEWEST),
            (FEWEST << 3, FEWEST),
            (FEWEST << 4, FEWEST << 1),
            (usize::MAX, MOST),
        ] {
            assert_eq!(Marks::for_keys(keys).0.len(), words, "{keys} keys");
        }
    }
}
