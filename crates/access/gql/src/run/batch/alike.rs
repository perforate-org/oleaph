//! Rows by which of them have the same key.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

/// Rows by the groups of those alike.
#[derive(Debug, Default)]
pub(super) struct Alike {
    /// The group of each row.
    pub groups: Vec<u32>,
    /// The first row of each group.
    pub firsts: Vec<u32>,
}

/// Numbers, spread by a number of this map's own that nobody can guess: whoever
/// picks what is stored cannot have many of them meet.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spread(u64);

impl Default for Spread {
    fn default() -> Self {
        Self(RandomState::new().hash_one(0_u64))
    }
}

impl BuildHasher for Spread {
    type Hasher = Folded;

    fn build_hasher(&self) -> Folded {
        Folded(self.0)
    }
}

/// Numbers, each multiplied in and folded in two.
#[derive(Debug, Clone, Copy)]
pub(super) struct Folded(u64);

/// An odd number whose bits are as good as random.
const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;

impl Hasher for Folded {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for some in bytes.chunks(8) {
            let mut word = [0; 8];
            for (to, byte) in word.iter_mut().zip(some) {
                *to = *byte;
            }
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u32(&mut self, i: u32) {
        self.write_u64(i.into());
    }

    fn write_u64(&mut self, i: u64) {
        let spread = u128::from(self.0 ^ i).wrapping_mul(u128::from(FACTOR | self.0));
        let [low, high] = [spread, spread >> 64_u32].map(|half| half & u128::from(u64::MAX));
        self.0 = u64::try_from(low ^ high).unwrap_or_default();
    }
}

/// So many different keys at most have their places made before they come.
const ROOM: usize = 4096;

impl Alike {
    /// Rows whose keys are `keys`, by which are equal, told apart by `S`.
    pub(super) fn by<K: Hash + Eq, S: BuildHasher + Default>(
        keys: impl ExactSizeIterator<Item = K>,
    ) -> Self {
        let few = keys.len().min(ROOM);
        let mut places: HashMap<K, u32, S> = HashMap::with_capacity_and_hasher(few, S::default());
        let mut alike = Self {
            groups: Vec::with_capacity(keys.len()),
            firsts: Vec::new(),
        };
        for (place, key) in (0_u32..).zip(keys) {
            let next = u32::try_from(alike.firsts.len()).unwrap_or(u32::MAX);
            let group = *places.entry(key).or_insert(next);
            if group == next {
                alike.firsts.push(place);
            }
            alike.groups.push(group);
        }
        alike
    }
}

/// The entries of `from` at `places`.
pub(super) fn picked<T: Clone>(from: &[T], places: &[u32]) -> Vec<T> {
    let at = |place: &u32| from.get(usize::try_from(*place).ok()?).cloned();
    let mut picked = Vec::with_capacity(places.len());
    picked.extend(places.iter().filter_map(at));
    picked
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::BuildHasher as _;

    use super::{FACTOR, Spread};

    #[test]
    fn numbers_that_differ_in_any_bit_are_spread_apart() {
        let spread = Spread::default();
        let long = (0..64).map(|bit| spread.hash_one(1_u64.rotate_left(bit)));
        assert_eq!(long.collect::<HashSet<_>>().len(), 64);
        let short = (0..32).map(|bit| spread.hash_one(1_u32.rotate_left(bit)));
        assert_eq!(short.collect::<HashSet<_>>().len(), 32);
    }

    #[test]
    fn numbers_are_spread_apart_by_whatever_number_a_map_has() {
        for own in [0, 1, FACTOR] {
            let spread = (0..64_u64).map(|number| Spread(own).hash_one(number));
            assert_eq!(spread.collect::<HashSet<_>>().len(), 64, "{own:x}");
        }
    }

    #[test]
    fn numbers_alike_at_one_end_differ_at_both_once_spread() {
        let spread = (0..64_u64).map(|number| Spread(1).hash_one(number << 58_u32));
        let spread: Vec<_> = spread.collect();
        let ends = [0_u32, 32].map(|by| spread.iter().map(move |one| (one >> by) & 0xffff_ffff));
        let differ = ends.map(|end| end.collect::<HashSet<_>>().len());
        assert_eq!(differ, [64, 64]);
        // As many bits are set as are not, or nearly so.
        let set: u32 = spread.iter().map(|one| one.count_ones()).sum();
        assert!((64 * 24..64 * 40).contains(&set), "{set} of {}", 64 * 64);
    }

    #[test]
    fn bytes_are_spread_apart_by_all_of_them() {
        let texts = ["", "a", "b", "12345678a", "12345678b", "a2345678b"];
        let spread = texts.map(|text| Spread(1).hash_one(text.as_bytes()));
        assert_eq!(HashSet::from(spread).len(), texts.len());
    }
}
