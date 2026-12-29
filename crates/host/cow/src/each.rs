//! The values of many keys, found on one way down the map.

use std::ops::Range;

use super::packed::Packed;
use super::values::{Lent, Pack};
use super::{Leaf, Node};

/// Which of `keys` at `within`, which ascend, is the first at or past `low`:
/// the end of `within`, if none is.
fn first_at(keys: &Packed, within: &Range<usize>, low: &[u8]) -> usize {
    let mut left = within.clone();
    loop {
        if left.is_empty() {
            return left.start;
        }
        let middle = left.start.midpoint(left.end);
        if keys.get(middle).is_some_and(|key| key < low) {
            left.start = middle.saturating_add(1);
        } else {
            left.end = middle;
        }
    }
}

/// Has `see` see the value of each of `keys` at `within`, which ascend and are
/// all below `node` if they are anywhere, with its place among them.
pub(super) fn below<'a, V: Pack>(
    node: &'a Node<V>,
    (keys, mut within): (&Packed, Range<usize>),
    see: &mut impl FnMut(usize, Option<Lent<'a, V>>),
) {
    let branch = match node {
        Node::Leaf(leaf) => return inside(leaf, (keys, within), see),
        Node::Branch(branch) => branch,
    };
    while let Some(key) = keys.get(within.start).filter(|_| !within.is_empty()) {
        let at = branch.child_for(key);
        let low = branch.lows.get(at);
        let end = low.map_or(within.end, |low| first_at(keys, &within, low));
        if let Some(child) = branch.children.get(at) {
            below(child, (keys, within.start..end), see);
        }
        // The first of them, at least, was below that child.
        within.start = end.max(within.start.saturating_add(1));
    }
}

/// As [`below`], of the keys that are in `leaf` if they are anywhere.
fn inside<'a, V: Pack>(
    leaf: &'a Leaf<V>,
    (keys, within): (&Packed, Range<usize>),
    see: &mut impl FnMut(usize, Option<Lent<'a, V>>),
) {
    let mut kept = leaf.keys.iter().enumerate().peekable();
    for place in within {
        let Some(key) = keys.get(place) else {
            return;
        };
        while kept.next_if(|(_, kept)| *kept < key).is_some() {}
        let there = kept.peek().filter(|(_, kept)| *kept == key);
        see(place, there.and_then(|(at, _)| leaf.values.get(*at)));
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
