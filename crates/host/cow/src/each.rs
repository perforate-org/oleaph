//! The values of many keys, found on one way down the map.

use std::ops::Range;

use super::packed::Packed;
use super::values::{Lent, Pack};
use super::{CowMap, Leaf, Node};

/// Which of `keys` at `within`, which ascend, is the first at or past `low`:
/// the end of `within`, if none is.
fn first_at(keys: &Packed, within: &Range<usize>, low: &[u8]) -> usize {
    let (mut from, mut to) = (within.start, within.end);
    while from < to {
        let middle = from.midpoint(to);
        if keys.get(middle).is_some_and(|key| key < low) {
            from = middle.saturating_add(1);
        } else {
            to = middle;
        }
    }
    from
}

impl<V: Pack> CowMap<V> {
    /// Has `see` see the value of each of `keys`, with its place among them.
    /// Of keys that ascend it looks at each node once, however many of them
    /// lie there.
    pub fn each<'a>(&'a self, keys: &Packed, mut see: impl FnMut(usize, Option<Lent<'a, V>>)) {
        if keys.iter().is_sorted() {
            self.root.each(keys, 0..keys.len(), &mut see);
        } else {
            for (place, key) in keys.iter().enumerate() {
                see(place, self.get(key));
            }
        }
    }
}

impl<V: Pack> Node<V> {
    /// As [`CowMap::each`], of the keys at `within`, which are all below this
    /// node if they are anywhere.
    fn each<'a>(
        &'a self,
        keys: &Packed,
        mut within: Range<usize>,
        see: &mut impl FnMut(usize, Option<Lent<'a, V>>),
    ) {
        let branch = match self {
            Self::Leaf(leaf) => return leaf.each(keys, within, see),
            Self::Branch(branch) => branch,
        };
        while let Some(key) = keys.get(within.start).filter(|_| !within.is_empty()) {
            let at = branch.child_for(key);
            let end = match branch.lows.get(at) {
                Some(low) => first_at(keys, &within, low),
                None => within.end,
            };
            if let Some(child) = branch.children.get(at) {
                child.each(keys, within.start..end, see);
            }
            within.start = end;
        }
    }
}

impl<V: Pack> Leaf<V> {
    /// As [`CowMap::each`], of the keys at `within`.
    fn each<'a>(
        &'a self,
        keys: &Packed,
        within: Range<usize>,
        see: &mut impl FnMut(usize, Option<Lent<'a, V>>),
    ) {
        let mut kept = self.keys.iter().enumerate().peekable();
        for place in within {
            let Some(key) = keys.get(place) else {
                return;
            };
            while kept.next_if(|(_, kept)| *kept < key).is_some() {}
            let there = kept.peek().filter(|(_, kept)| *kept == key);
            see(place, there.and_then(|(at, _)| self.values.get(*at)));
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::{btree_map, vec};
    use proptest::prelude::*;

    use crate::{CowMap, Packed};

    proptest! {
        #[test]
        fn values_found_together_are_those_found_one_by_one(
            held in btree_map(0_u16..600, any::<u32>(), 0..400),
            mut asked in vec(0_u16..620, 0..200),
            is_sorted in any::<bool>(),
        ) {
            let mut map = CowMap::<u32>::default();
            for (key, value) in &held {
                map.update(&key.to_be_bytes(), |kept| *kept = *value);
            }
            if is_sorted {
                asked.sort_unstable();
            }
            let mut keys = Packed::new();
            for key in &asked {
                keys.push(&key.to_be_bytes());
            }
            let mut seen = Vec::new();
            map.each(&keys, |place, value| {
                seen.push((place, value.map(|value| value.whole().into_owned())));
            });
            let wanted = asked.iter().map(|key| held.get(key).copied());
            prop_assert_eq!(seen, wanted.enumerate().collect::<Vec<_>>());
        }
    }
}
