use std::collections::BTreeMap;
use std::ops::Bound::{self, Excluded, Included, Unbounded};

use proptest::prelude::*;

use super::{CowMap, FEWEST, FILL, Keep, MOST, Weigh};

/// An odd value weighs one, an even one nothing.
impl Weigh for u32 {
    fn weight(&self) -> u64 {
        u64::from(self % 2)
    }
}

/// How many odd values `expected` holds between two bounds.
fn odd(expected: &BTreeMap<Vec<u8>, u32>, start: &Bound<Vec<u8>>, end: &Bound<Vec<u8>>) -> u64 {
    if !ordered(start, end) {
        return 0;
    }
    let odd = expected
        .range::<Vec<u8>, _>((start.clone(), end.clone()))
        .filter(|(_, value)| *value % 2 == 1)
        .count();
    u64::try_from(odd).unwrap()
}

#[derive(Debug, Clone)]
enum Op {
    Put(Vec<u8>, u32),
    Add(Vec<u8>),
    Remove(Vec<u8>),
    /// Adds one to the key's value if it holds the key, and drops it if
    /// the value is then a multiple of this.
    Prune(Vec<u8>, u32),
    /// Keeps the keys whose value is not a multiple of this, and adds one
    /// to those it keeps.
    Retain(u32),
    SplitOff(Vec<u8>),
    /// Clones it, goes on with the clone, and checks the original did not
    /// change.
    Fork,
}

fn key() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(0_u8..8, 0..4)
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (key(), any::<u32>()).prop_map(|(key, value)| Op::Put(key, value)),
        2 => key().prop_map(Op::Add),
        4 => key().prop_map(Op::Remove),
        4 => (key(), 1_u32..4).prop_map(|(key, by)| Op::Prune(key, by)),
        1 => (2_u32..6).prop_map(Op::Retain),
        1 => key().prop_map(Op::SplitOff),
        1 => Just(Op::Fork),
    ]
}

fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
    prop_oneof![
        key().prop_map(Included),
        key().prop_map(Excluded),
        Just(Unbounded),
    ]
}

fn all(map: &CowMap<u32>) -> Vec<(Vec<u8>, u32)> {
    map.range(Unbounded, Unbounded)
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

fn model(map: &BTreeMap<Vec<u8>, u32>) -> Vec<(Vec<u8>, u32)> {
    map.iter()
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

fn as_ref(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    bound.as_ref().map(Vec::as_slice)
}

fn ordered(start: &Bound<Vec<u8>>, end: &Bound<Vec<u8>>) -> bool {
    match (start, end) {
        (Included(start), Included(end)) => start <= end,
        (Included(start) | Excluded(start), Excluded(end)) | (Excluded(start), Included(end)) => {
            start < end
        }
        _ => true,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn it_reads_as_a_btree_map_does(
        ops in prop::collection::vec(op(), 0..600),
        ranges in prop::collection::vec((bound(), bound()), 8),
    ) {
        let mut map = CowMap::<u32>::default();
        let mut expected = BTreeMap::new();
        for op in ops {
            match op {
                Op::Put(key, value) => {
                    map.update(key.clone(), |kept| *kept = value);
                    let _former = expected.insert(key, value);
                }
                Op::Add(key) => {
                    map.update(key.clone(), |kept| *kept = kept.wrapping_add(1));
                    let kept = expected.entry(key).or_insert(0_u32);
                    *kept = kept.wrapping_add(1);
                }
                Op::Remove(key) => prop_assert_eq!(map.remove(&key), expected.remove(&key)),
                Op::Prune(key, by) => {
                    let prune = |value: &mut u32| {
                        *value = value.wrapping_add(1);
                        if value.is_multiple_of(by) { Keep::Dropped } else { Keep::Kept }
                    };
                    map.prune(&key, prune);
                    if let Some(value) = expected.get_mut(&key)
                        && prune(value) == Keep::Dropped
                    {
                        let _dropped = expected.remove(&key);
                    }
                }
                Op::Retain(by) => {
                    let keep = |value: &mut u32| {
                        let kept = !value.is_multiple_of(by);
                        *value = value.wrapping_add(1);
                        kept
                    };
                    map.retain(|_, value| keep(value));
                    expected.retain(|_, value| keep(value));
                }
                Op::SplitOff(at) => {
                    let right = map.split_off(&at);
                    let expected_right = expected.split_off(&at);
                    prop_assert_eq!(all(&right), model(&expected_right));
                    prop_assert_eq!(right.len(), expected_right.len());
                }
                Op::Fork => {
                    let original = map.clone();
                    let before = all(&original);
                    map.update(vec![9], |kept| *kept = 9);
                    let _former = expected.insert(vec![9], 9);
                    prop_assert_eq!(all(&original), before);
                }
            }
            prop_assert_eq!(map.len(), expected.len());
            prop_assert_eq!(map.weigh(Unbounded, Unbounded), odd(&expected, &Unbounded, &Unbounded));
        }
        prop_assert_eq!(all(&map), model(&expected));
        for (key, value) in &expected {
            prop_assert_eq!(map.get(key), Some(value));
        }
        prop_assert_eq!(map.get(&[7, 7, 7, 7, 7]), None);
        for (start, end) in &ranges {
            let read: Vec<_> = map.range(as_ref(start), as_ref(end)).map(|(key, value)| (key.clone(), *value)).collect();
            let wanted: Vec<_> = if ordered(start, end) {
                expected.range::<Vec<u8>, _>((start.clone(), end.clone())).map(|(key, value)| (key.clone(), *value)).collect()
            } else {
                Vec::new()
            };
            prop_assert_eq!(read, wanted, "{:?}..{:?}", start, end);
            prop_assert_eq!(map.weigh(as_ref(start), as_ref(end)), odd(&expected, start, end), "{:?}..{:?}", start, end);
            let ranked: Vec<&Vec<u8>> = expected
                .range::<Vec<u8>, _>((start.clone(), Unbounded))
                .filter(|(_, value)| *value % 2 == 1)
                .map(|(key, _)| key)
                .collect();
            for index in 0..=ranked.len() {
                let found = map.nth(as_ref(start), u64::try_from(index).unwrap());
                prop_assert_eq!(found, ranked.get(index).map(|key| key.as_slice()), "{:?} #{}", start, index);
            }
        }
        let rebuilt = CowMap::build(map.clone().into_entries());
        prop_assert_eq!(&rebuilt, &map);
    }
}

#[test]
fn many_keys_grow_and_shrink_the_tree() {
    let keys: Vec<Vec<u8>> = (0..20_000_u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let mut map = CowMap::<u32>::default();
    for (n, key) in (0_u32..).zip(&keys) {
        map.update(key.clone(), |kept| *kept = n);
    }
    let shared = map.clone();
    assert!(depth(&map) >= 3, "{} levels", depth(&map));
    // The odd values weigh one: half the keys, counted down the tree.
    assert_eq!(map.weigh(Unbounded, Unbounded), 10_000);
    assert_eq!(map.weigh(Unbounded, Excluded(&keys[12_345])), 6_172);
    assert_eq!(map.nth(Unbounded, 4_999), Some(keys[9_999].as_slice()));
    assert_eq!(map.nth(Included(&keys[100]), 0), Some(keys[101].as_slice()));
    for key in keys.iter().step_by(2) {
        assert!(map.remove(key).is_some());
    }
    assert_eq!(map.len(), 10_000);
    assert_eq!(
        map.weigh(Unbounded, Unbounded),
        10_000,
        "only keys that weigh nothing went"
    );
    assert_eq!(
        map.weigh(Excluded(&keys[1]), Included(&keys[19_999])),
        9_999
    );
    assert_eq!(shared.len(), 20_000, "the clone kept every key");
    assert_eq!(shared.range(Unbounded, Unbounded).count(), 20_000);
    for key in keys.iter().skip(1).step_by(2) {
        assert!(map.remove(key).is_some());
    }
    assert_eq!(map.len(), 0);
    assert_eq!(depth(&map), 1, "it folded back to a leaf");
    assert_eq!(shared.get(&keys[123]), Some(&123));
}

#[test]
fn nodes_stay_within_their_bounds() {
    let mut map = CowMap::<u32>::default();
    for n in 0..5_000_u32 {
        map.update(
            n.wrapping_mul(2_654_435_761).to_be_bytes().to_vec(),
            |kept| *kept = n,
        );
    }
    // A split leaves each half at least half full.
    if let super::Node::Branch(branch) = &*map.root {
        let narrowest = branch.children.iter().map(|child| narrowest(child)).min();
        assert!(narrowest >= Some(MOST >> 1), "{narrowest:?}");
    }
    for n in (0..5_000_u32).filter(|n| n % 3 != 0) {
        let _gone = map.remove(&n.wrapping_mul(2_654_435_761).to_be_bytes());
    }
    assert!(widest(&map.root) <= MOST);
}

#[test]
fn a_node_merges_once_it_holds_fewer_than_the_fewest() {
    // Two leaves of `FILL` under the root.
    let key = |n: usize| n.to_be_bytes().to_vec();
    let mut map = CowMap::build((0..FILL << 1).map(|n| (key(n), 0_u32)).collect());
    assert_eq!(depth(&map), 2);
    for n in FEWEST..FILL {
        let _gone = map.remove(&key(n));
    }
    assert_eq!(depth(&map), 2, "the fewest stay apart");
    let _gone = map.remove(&key(0));
    assert_eq!(depth(&map), 1, "fewer merge into one leaf");
    assert_eq!(map.len(), FILL.saturating_add(FEWEST).saturating_sub(1));
}

#[test]
fn a_retain_leaves_no_empty_node() {
    let key = |n: usize| n.to_be_bytes().to_vec();
    let mut map = CowMap::build((0..MOST * MOST).map(|n| (key(n), 0_u32)).collect());
    // Empties every other leaf, and more.
    map.retain(|kept, _| kept.last().is_some_and(|last| last % 32 < 4));
    assert_eq!(map.len(), (MOST * MOST) >> 3);
    assert!(narrowest(&map.root) > 0);
    // Emptied, it is one empty leaf again, which takes keys.
    map.retain(|_, _| false);
    assert_eq!((depth(&map), map.len()), (1, 0));
    map.update(b"a".to_vec(), |kept| *kept = 1);
    assert_eq!(map.get(b"a"), Some(&1));
}

#[test]
fn a_map_shows_as_its_entries() {
    let mut map = CowMap::<u32>::default();
    map.update(b"a".to_vec(), |kept| *kept = 1);
    let model = BTreeMap::from([(b"a".to_vec(), 1_u32)]);
    assert_eq!(format!("{map:?}"), format!("{model:?}"));
    let range = map.range(Unbounded, Excluded(&b"b"[..]));
    assert_eq!(format!("{range:?}"), "Range { end: Excluded([98]), .. }");
}

fn depth(map: &CowMap<u32>) -> usize {
    let mut node = &*map.root;
    let mut levels = 1_usize;
    while let super::Node::Branch(branch) = node {
        node = &branch.children[0];
        levels = levels.saturating_add(1);
    }
    levels
}

/// The fewest entries or children of `node` and the nodes below it.
fn narrowest(node: &super::Node<u32>) -> usize {
    match node {
        super::Node::Leaf(entries) => entries.len(),
        super::Node::Branch(branch) => branch
            .children
            .iter()
            .map(|child| narrowest(child))
            .min()
            .unwrap_or(0)
            .min(branch.children.len()),
    }
}

fn widest(node: &super::Node<u32>) -> usize {
    match node {
        super::Node::Leaf(entries) => entries.len(),
        super::Node::Branch(branch) => branch
            .children
            .iter()
            .map(|child| widest(child))
            .max()
            .unwrap_or(0)
            .max(branch.children.len()),
    }
}
