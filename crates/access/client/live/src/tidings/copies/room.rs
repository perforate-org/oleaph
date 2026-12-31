//! Which of some things have room.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;

/// About how many bytes a thing takes besides its own: its place in the tables,
/// and what minds it.
const EACH: usize = 1 << 10;

/// What one use of a thing is worth, by its weight.
const USE: u64 = 1 << 40;

/// Things by their keys, whose weights come to so much at most.
///
/// Without room for all, the one goes that is worth least: that was used the
/// least for its weight, where what others were used for before it came counts
/// for nothing. That is GreedyDual-Size-Frequency (Cherkasova, 1998), of
/// things that are as costly to get again as each other.
#[derive(Debug)]
pub(super) struct Room<K, T> {
    most: usize,
    weight: usize,
    /// What the last that went was worth.
    floor: u64,
    held: HashMap<K, Held<T>>,
    /// Each, by its worth, and by its number where that is the same.
    ranks: BTreeSet<(u64, u64, K)>,
    numbers: u64,
}

#[derive(Debug)]
struct Held<T> {
    thing: T,
    weight: usize,
    uses: u64,
    rank: (u64, u64),
}

impl<K: Clone + Eq + Hash + Ord, T> Room<K, T> {
    /// Room for what weighs `most` together.
    pub(super) fn of(most: usize) -> Self {
        Self {
            most,
            weight: 0,
            floor: 0,
            held: HashMap::new(),
            ranks: BTreeSet::new(),
            numbers: 0,
        }
    }

    /// The thing of `key`, which somebody uses.
    pub(super) fn used(&mut self, key: &K) -> Option<&T> {
        let number = self.numbered();
        let held = self.held.get_mut(key)?;
        held.uses = held.uses.saturating_add(1);
        rank(&mut self.ranks, (key, held), (self.floor, number));
        Some(&held.thing)
    }

    /// Holds `thing`, which weighs `weight`, for `key`: what goes for it, which
    /// may be itself.
    pub(super) fn put(&mut self, key: K, thing: T, weight: usize) -> Vec<T> {
        let mut left: Vec<_> = self.remove_if(&key, |_| true).into_iter().collect();
        let number = self.numbered();
        let mut held = Held {
            thing,
            weight: weight.saturating_add(EACH),
            uses: 1,
            rank: (0, 0),
        };
        self.weight = self.weight.saturating_add(held.weight);
        rank(&mut self.ranks, (&key, &mut held), (self.floor, number));
        let _none = self.held.insert(key, held);
        left.extend(self.fit());
        left
    }

    /// The thing of `key` weighs `weight`, if `is_it`: what goes for that.
    pub(super) fn weigh(
        &mut self,
        key: &K,
        weight: usize,
        is_it: impl FnOnce(&T) -> bool,
    ) -> Vec<T> {
        let number = self.numbered();
        if let Some(held) = self.held.get_mut(key)
            && is_it(&held.thing)
        {
            self.weight = self.weight.saturating_sub(held.weight);
            held.weight = weight.saturating_add(EACH);
            self.weight = self.weight.saturating_add(held.weight);
            rank(&mut self.ranks, (key, held), (self.floor, number));
        }
        self.fit()
    }

    /// Holds the thing of `key` no more, if `is_it`.
    pub(super) fn remove_if(&mut self, key: &K, is_it: impl FnOnce(&T) -> bool) -> Option<T> {
        if is_it(&self.held.get(key)?.thing) {
            self.remove(key)
        } else {
            None
        }
    }

    fn remove(&mut self, key: &K) -> Option<T> {
        let held = self.held.remove(key)?;
        self.weight = self.weight.saturating_sub(held.weight);
        let _was = self.ranks.remove(&(held.rank.0, held.rank.1, key.clone()));
        Some(held.thing)
    }

    /// Has those go that are worth least, until the others have room.
    fn fit(&mut self) -> Vec<T> {
        let mut left = Vec::new();
        while self.weight > self.most
            && let Some((worth, _, key)) = self.ranks.first().cloned()
        {
            self.floor = worth;
            left.extend(self.remove(&key));
        }
        left
    }

    const fn numbered(&mut self) -> u64 {
        self.numbers = self.numbers.saturating_add(1);
        self.numbers
    }
}

/// Ranks what is `held` for `key` anew, among things worth `floor` at least,
/// as `number`.
fn rank<K: Clone + Ord, T>(
    ranks: &mut BTreeSet<(u64, u64, K)>,
    (key, held): (&K, &mut Held<T>),
    (floor, number): (u64, u64),
) {
    let _was = ranks.remove(&(held.rank.0, held.rank.1, key.clone()));
    let weight = u64::try_from(held.weight).unwrap_or(u64::MAX).max(1);
    let worth = USE.checked_div(weight).unwrap_or(USE);
    held.rank = (
        floor.saturating_add(worth.saturating_mul(held.uses)),
        number,
    );
    let _new = ranks.insert((held.rank.0, held.rank.1, key.clone()));
}

#[cfg(test)]
mod tests {
    use super::{EACH, Room};

    /// Room for `most` things that weigh nothing of their own.
    fn room(most: usize) -> Room<&'static str, &'static str> {
        Room::of(most.checked_mul(EACH).unwrap())
    }

    #[test]
    fn the_one_used_least_goes_and_then_the_one_used_longest_ago() {
        let mut room = room(3);
        for name in ["a", "b", "c"] {
            assert!(room.put(name, name, 0).is_empty(), "{name} has room");
        }
        assert_eq!(room.used(&"a"), Some(&"a"));
        assert_eq!(room.used(&"d"), None);
        assert_eq!(room.put("d", "d", 0), ["b"]);
        assert_eq!(room.put("e", "e", 0), ["c"]);
        assert_eq!(room.used(&"a"), Some(&"a"));
    }

    #[test]
    fn what_was_used_often_once_goes_after_all() {
        let mut room = room(2);
        assert!(room.put("old", "old", 0).is_empty());
        for _ in 0..5 {
            assert!(room.used(&"old").is_some());
        }
        let names = [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n",
        ];
        let went: Vec<_> = names
            .iter()
            .flat_map(|name| room.put(name, name, 0))
            .collect();
        assert!(went.contains(&"old"), "{went:?}");
        assert_eq!(went.first(), Some(&"a"), "not at once");
    }

    #[test]
    fn many_light_things_stay_for_a_heavy_one() {
        let mut room = room(8);
        for name in ["a", "b", "c", "d"] {
            assert!(room.put(name, name, 0).is_empty());
        }
        assert_eq!(room.put("heavy", "heavy", 4 << 10), ["heavy"]);
        assert!(room.put("less", "less", 3 << 10).is_empty(), "to the byte");
    }

    #[test]
    fn a_thing_weighs_what_it_is_said_to_if_it_is_still_there() {
        let mut room = room(3);
        assert!(room.put("a", "a", 0).is_empty());
        assert!(room.put("b", "b", 0).is_empty());
        assert!(room.weigh(&"a", 9 << 10, |_| false).is_empty());
        assert_eq!(room.weigh(&"a", 2 << 10, |_| true), ["a"]);
        assert!(room.weigh(&"a", 9 << 10, |_| true).is_empty(), "it went");
        assert!(room.put("c", "c", EACH).is_empty(), "what it took is free");
        assert!(room.weigh(&"c", 0, |_| true).is_empty());
        assert!(room.put("d", "d", 0).is_empty(), "less than before");
    }

    #[test]
    fn a_thing_in_the_place_of_another_has_that_go() {
        let mut room = room(2);
        assert!(room.put("a", "first", 0).is_empty());
        assert_eq!(room.put("a", "second", 0), ["first"]);
        assert_eq!(room.remove_if(&"a", |thing| *thing == "first"), None);
        assert_eq!(
            room.remove_if(&"a", |thing| *thing == "second"),
            Some("second")
        );
        assert!(room.put("b", "b", EACH).is_empty(), "nothing else is there");
    }
}
