use std::collections::BTreeMap;
use std::ops::Bound::{self, Excluded, Included, Unbounded};

use oleaph_codec::Order;
use proptest::prelude::*;

use super::{CowMap, FEWEST, FILL, Keep, MOST, Pack, Parts, Weigh, Weight};

/// An odd value counts as one, an even one as nothing; a key takes its
/// length and the value's.
impl Weigh for u32 {
    fn weight(&self, key: &[u8]) -> Weight {
        Weight::new(u64::from(self % 2), bytes(key, *self))
    }
}

/// A multiple of three packs, to as many bytes after its head as it leaves
/// divided by seven; the others are kept apart.
impl Pack for u32 {
    fn pack(&self) -> Option<Parts<'_>> {
        let rest = usize::try_from(self % 7).unwrap();
        self.is_multiple_of(3)
            .then(|| (u64::from(*self).to_le_bytes(), &[7; 7][..rest]))
    }

    fn unpack((head, rest): Parts<'_>) -> Self {
        let value = Self::try_from(u64::from_le_bytes(head)).unwrap();
        assert_eq!(value.pack(), Some((head, rest)), "as it was packed");
        value
    }

    fn weight_of(parts: Parts<'_>, key: &[u8]) -> Weight {
        Self::unpack(parts).weight(key)
    }
}

/// The bytes of `key` with `value`, as the map weighs them.
fn bytes(key: &[u8], value: u32) -> u64 {
    u64::try_from(key.len())
        .unwrap()
        .saturating_add(u64::from(value % 7))
}

/// The key `CowMap::reaching` should find in `expected` for `left`.
fn reaching(expected: &BTreeMap<Vec<u8>, u32>, left: u64) -> Option<&[u8]> {
    let mut sum = 0;
    expected.iter().find_map(|(key, value)| {
        sum = bytes(key, *value).saturating_add(sum);
        (sum > left).then_some(key.as_slice())
    })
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
    /// Adds one to the key's value if it holds the key and the value is
    /// not one less than a multiple of five, and drops it if the value is
    /// then a multiple of this.
    Prune(Vec<u8>, u32),
    /// Keeps the keys whose value is not a multiple of this, and adds one
    /// to those it keeps.
    Retain(u32),
    SplitOff(Vec<u8>),
    /// Splits it at each of these, changes the parts, and joins them again.
    Rejoin(BTreeMap<Vec<u8>, bool>),
    /// Clones it and holds the clone until the next fork or the end, so
    /// that the ops between run on shared nodes, then checks the clone did
    /// not change.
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
        2 => prop::collection::btree_map(key(), any::<bool>(), 0..6).prop_map(Op::Rejoin),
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
        .map(|(key, value)| (key.to_vec(), value.whole().into_owned()))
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

/// The value `map` holds of `key`.
fn read(map: &CowMap<u32>, key: &[u8]) -> Option<u32> {
    map.get(key).map(|value| value.whole().into_owned())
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
        let mut held = None;
        for op in ops {
            match op {
                Op::Put(key, value) => {
                    map.update(&key, |kept| *kept = value);
                    let _former = expected.insert(key, value);
                }
                Op::Add(key) => {
                    map.update(&key, |kept| *kept = kept.wrapping_add(1));
                    let kept = expected.entry(key).or_insert(0_u32);
                    *kept = kept.wrapping_add(1);
                }
                Op::Remove(key) => prop_assert_eq!(map.remove(&key), expected.remove(&key)),
                Op::Prune(key, by) => {
                    let prune = |value: &mut u32| {
                        *value = value.wrapping_add(1);
                        if value.is_multiple_of(by) { Keep::Dropped } else { Keep::Kept }
                    };
                    let due = |value: &u32| value % 5 != 4;
                    map.prune(&key, due, prune);
                    if let Some(value) = expected.get_mut(&key)
                        && due(value)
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
                    sound(&right);
                }
                Op::Rejoin(cuts) => {
                    let mut parts = vec![map];
                    for (at, drops) in &cuts {
                        let last = parts.last_mut().unwrap();
                        let mut right = last.split_off(at);
                        if *drops {
                            // The first key past the cut goes, if any.
                            let first = right.range(Unbounded, Unbounded).next().map(|(key, _)| key.to_vec());
                            if let Some(first) = first {
                                let _removed = (right.remove(&first), expected.remove(&first));
                            }
                        }
                        parts.push(right);
                    }
                    map = CowMap::default();
                    for part in parts {
                        map.join(part);
                        sound(&map);
                    }
                }
                Op::Fork => {
                    if let Some((original, before)) = held.take() {
                        prop_assert_eq!(all(&original), before);
                    }
                    held = Some((map.clone(), all(&map)));
                }
            }
            prop_assert_eq!(map.len(), expected.len());
            sound(&map);
            prop_assert_eq!(map.weigh(Unbounded, Unbounded).counted(), odd(&expected, &Unbounded, &Unbounded));
            let total: u64 = expected.iter().map(|(key, value)| bytes(key, *value)).sum();
            prop_assert_eq!(map.bytes(), total);
        }
        if let Some((original, before)) = held {
            prop_assert_eq!(all(&original), before);
        }
        let total = map.bytes();
        for left in (0..=total).step_by(3).chain([total.saturating_sub(1)]) {
            prop_assert_eq!(map.reaching(left), reaching(&expected, left), "{}", left);
        }
        prop_assert_eq!(all(&map), model(&expected));
        for (key, value) in &expected {
            prop_assert_eq!(read(&map, key), Some(*value));
        }
        prop_assert!(map.get(&[7, 7, 7, 7, 7]).is_none());
        for (start, end) in &ranges {
            let read: Vec<_> = map.range(as_ref(start), as_ref(end)).map(|(key, value)| (key.to_vec(), value.whole().into_owned())).collect();
            let wanted: Vec<_> = if ordered(start, end) {
                expected.range::<Vec<u8>, _>((start.clone(), end.clone())).map(|(key, value)| (key.clone(), *value)).collect()
            } else {
                Vec::new()
            };
            if ordered(start, end) {
                let mut back: Vec<_> = map.walk(Order::Descending, as_ref(start), as_ref(end)).map(|(key, value)| (key.to_vec(), value.whole().into_owned())).collect();
                back.reverse();
                prop_assert_eq!(&back, &wanted, "{:?}..{:?}, back", start, end);
            }
            prop_assert_eq!(read, wanted, "{:?}..{:?}", start, end);
            prop_assert_eq!(map.weigh(as_ref(start), as_ref(end)).counted(), odd(&expected, start, end), "{:?}..{:?}", start, end);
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
fn maps_of_the_same_keys_with_other_values_differ() {
    // One value packs and the other does not, or both do.
    for (one, other) in [(3, 4), (3, 6), (4, 5)] {
        let map = |value| CowMap::build(vec![(b"a".to_vec(), value)]);
        assert_ne!(map(one), map(other), "{one} and {other}");
        assert_eq!(map(one), map(one));
    }
}

#[test]
fn many_keys_grow_and_shrink_the_tree() {
    let keys: Vec<Vec<u8>> = (0..20_000_u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let mut map = CowMap::<u32>::default();
    for (n, key) in (0_u32..).zip(&keys) {
        map.update(key, |kept| *kept = n);
    }
    let shared = map.clone();
    assert!(depth(&map) >= 3, "{} levels", depth(&map));
    // The odd values weigh one: half the keys, counted down the tree.
    assert_eq!(map.weigh(Unbounded, Unbounded).counted(), 10_000);
    assert_eq!(
        map.weigh(Unbounded, Excluded(&keys[12_345])).counted(),
        6_172
    );
    assert_eq!(map.nth(Unbounded, 4_999), Some(keys[9_999].as_slice()));
    assert_eq!(map.nth(Included(&keys[100]), 0), Some(keys[101].as_slice()));
    for key in keys.iter().step_by(2) {
        assert!(map.remove(key).is_some());
    }
    assert_eq!(map.len(), 10_000);
    assert_eq!(
        map.weigh(Unbounded, Unbounded).counted(),
        10_000,
        "only keys that weigh nothing went"
    );
    assert_eq!(
        map.weigh(Excluded(&keys[1]), Included(&keys[19_999]))
            .counted(),
        9_999
    );
    assert_eq!(shared.len(), 20_000, "the clone kept every key");
    assert_eq!(shared.range(Unbounded, Unbounded).count(), 20_000);
    for key in keys.iter().skip(1).step_by(2) {
        assert!(map.remove(key).is_some());
    }
    assert_eq!(map.len(), 0);
    assert_eq!(depth(&map), 1, "it folded back to a leaf");
    assert_eq!(read(&shared, &keys[123]), Some(123));
}

#[test]
fn nodes_stay_within_their_bounds() {
    let mut map = CowMap::<u32>::default();
    for n in 0..5_000_u32 {
        map.update(&n.wrapping_mul(2_654_435_761).to_be_bytes(), |kept| {
            *kept = n;
        });
    }
    assert!(widest(&map.root) <= MOST);
    // Keys in no order leave leaves more than half full.
    assert!(map.len() > leaves(&map.root) * (MOST >> 1));
    for n in (0..5_000_u32).filter(|n| n % 3 != 0) {
        let _gone = map.remove(&n.wrapping_mul(2_654_435_761).to_be_bytes());
    }
    assert!(widest(&map.root) <= MOST);
}

#[test]
fn keys_in_order_fill_their_leaves() {
    let all: Vec<u32> = (0..5_000).collect();
    // Rows of a few kinds that grow side by side, each in order.
    let kinds: Vec<u32> = (0..5_000).map(|n| (n % 4) << 16 | n >> 2).collect();
    let falling: Vec<u32> = all.iter().rev().copied().collect();
    for (what, keys, fill) in [("up", all, 15), ("down", falling, 7), ("kinds", kinds, 15)] {
        let mut map = CowMap::<u32>::default();
        for key in &keys {
            map.update(&key.to_be_bytes(), |kept| *kept = *key);
        }
        let leaves = leaves(&map.root);
        assert!(map.len() > leaves * fill, "{what}: {leaves} leaves");
        sound(&map);
    }
}

#[test]
fn a_leaf_splits_after_the_last_key_of_its_kind() {
    // One more than fit, the first `like` of them of one kind.
    let leaf = |like: usize| {
        let mut leaf = super::Leaf::<u32>::new();
        for at in 0..=MOST {
            let key = [u8::from(at >= like), u8::try_from(at).expect("few")];
            leaf.keys.insert(at, &[&key]);
        }
        leaf
    };
    let half = MOST >> 1;
    // Added last of its kind, and past the middle.
    for at in half..MOST {
        assert_eq!(leaf(at + 1).parting(at), at + 1, "{at}");
    }
    // Last of its kind, but with few before it.
    assert_eq!(leaf(3).parting(2), half);
    // Among its own kind, near the end and in the middle.
    for at in [half, MOST - 1] {
        assert_eq!(leaf(MOST + 1).parting(at), half, "{at}");
    }
    // Last of all.
    assert_eq!(leaf(MOST + 1).parting(MOST), MOST);
    // As like the one before it as the one after.
    let mut even = super::Leaf::<u32>::new();
    for at in 0..=MOST {
        even.keys.insert(at, &[&[u8::try_from(at).expect("few")]]);
    }
    assert_eq!(even.parting(half + 1), half);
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
    map.update(b"a", |kept| *kept = 1);
    assert_eq!(read(&map, b"a"), Some(1));
}

#[test]
fn a_map_shows_as_its_entries() {
    let mut map = CowMap::<u32>::default();
    map.update(b"a", |kept| *kept = 1);
    let model = BTreeMap::from([(b"a".to_vec(), 1_u32)]);
    assert_eq!(format!("{map:?}"), format!("{model:?}"));
    let range = map.range(Unbounded, Excluded(&b"b"[..]));
    assert_eq!(
        format!("{range:?}"),
        "Range { order: Ascending, last: Excluded([98]), .. }"
    );
}

/// Checks the shape of `map`: its root is a leaf or has two children or
/// more, no other node is empty, every leaf lies at the same depth, each
/// child's keys lie between the lows around it, and each branch weighs
/// what its children do.
fn sound(map: &CowMap<u32>) {
    if let super::Node::Branch(branch) = &*map.root {
        assert!(branch.children.len() >= 2, "a root branch of one child");
    }
    let mut depths = std::collections::BTreeSet::new();
    shaped(&map.root, (Unbounded, Unbounded), 1, &mut depths);
    assert!(depths.len() <= 1, "leaves at depths {depths:?}");
    assert_eq!(u64::try_from(map.len()).unwrap(), map.root.weight().keys);
}

fn shaped(
    node: &super::Node<u32>,
    (low, high): (Bound<&[u8]>, Bound<&[u8]>),
    depth: usize,
    depths: &mut std::collections::BTreeSet<usize>,
) {
    match node {
        super::Node::Leaf(leaf) => {
            let _new = depths.insert(depth);
            assert_eq!(leaf.keys.len(), leaf.values.len());
            for key in leaf.keys.iter() {
                assert!(
                    std::ops::RangeBounds::contains(&(low, high), &key),
                    "a key out of its node"
                );
            }
        }
        super::Node::Branch(branch) => {
            assert_eq!(branch.lows.len().saturating_add(1), branch.children.len());
            let weight = branch.children.iter().fold(Weight::ZERO, |sum, child| {
                assert!(child.size() > 0, "an empty node");
                sum.plus(child.weight())
            });
            assert_eq!(branch.weight, weight);
            let lows = branch.lows.iter();
            let starts = std::iter::once(low).chain(lows.clone().map(Included));
            let ends = lows.map(Excluded).chain(std::iter::once(high));
            for ((child, start), end) in branch.children.iter().zip(starts).zip(ends) {
                shaped(child, (start, end), depth.saturating_add(1), depths);
            }
        }
    }
}

#[test]
fn parts_joined_again_leave_no_node_small() {
    let key = |at: u32| at.to_be_bytes().to_vec();
    let build =
        |keys: std::ops::Range<u32>| CowMap::<u32>::build(keys.map(|at| (key(at), at)).collect());
    for size in [1, 5, 40, 700, 5_000] {
        let whole = build(0..size);
        for at in (0..=size).step_by(usize::try_from(size.div_ceil(13)).unwrap()) {
            let mut left = whole.clone();
            let right = left.split_off(&key(at));
            left.join(right);
            sound(&left);
            assert_eq!(left, whole);
            assert_eq!(depth(&left), depth(&whole), "{size} at {at}");
            if let super::Node::Branch(root) = &*left.root {
                let bounds = root
                    .children
                    .iter()
                    .map(|child| (narrowest(child), widest(child)));
                assert!(
                    bounds.clone().all(|(least, _)| least >= FEWEST),
                    "{size} at {at}"
                );
                assert!(
                    bounds.clone().all(|(_, most)| most <= MOST),
                    "{size} at {at}"
                );
            }
        }
        // One much deeper than the other.
        let mut few = build(0..1);
        few.join(build(1..size));
        assert_eq!(few, whole);
        sound(&few);
        let mut many = build(0..size);
        many.join(build(size..size + 1));
        assert_eq!(many, build(0..size + 1));
        sound(&many);
    }
}

#[test]
fn a_split_cuts_one_path_and_shares_the_rest() {
    let keys: Vec<Vec<u8>> = (0..20_000_u32).map(|n| n.to_be_bytes().to_vec()).collect();
    let mut map = CowMap::<u32>::default();
    for (n, key) in (0_u32..).zip(&keys) {
        map.update(key, |kept| *kept = n);
    }
    for at in [0_usize, 1, 7_777, 12_345, 19_999] {
        let mut left = map.clone();
        let right = left.split_off(&keys[at]);
        sound(&left);
        sound(&right);
        assert_eq!(
            (left.len(), right.len()),
            (at, 20_000_usize.saturating_sub(at))
        );
        assert_eq!(
            right.range(Unbounded, Unbounded).next().map(|(key, _)| key),
            Some(keys[at].as_slice())
        );
        assert_eq!(
            left.weigh(Unbounded, Unbounded)
                .counted()
                .saturating_add(right.weigh(Unbounded, Unbounded).counted()),
            10_000
        );
        // Only the nodes on the path are new: the rest are the map's.
        let fresh = fresh(&map.root, &left.root).saturating_add(fresh(&map.root, &right.root));
        assert!(fresh <= depth(&map).saturating_mul(2), "{fresh} new nodes");
    }
    let mut all = map.clone();
    let none = all.split_off(&[0xff; 5]);
    assert_eq!((all.len(), none.len(), depth(&none)), (20_000, 0, 1));
}

/// How many nodes of `of` are not the very nodes of `kept`, by address.
fn fresh(kept: &super::Node<u32>, of: &super::Node<u32>) -> usize {
    let mut addresses = std::collections::BTreeSet::new();
    let mut kept_nodes = vec![kept];
    while let Some(node) = kept_nodes.pop() {
        let _new = addresses.insert(std::ptr::from_ref(node).addr());
        if let super::Node::Branch(branch) = node {
            kept_nodes.extend(branch.children.iter().map(|child| &**child));
        }
    }
    let mut count = 0_usize;
    let mut stack = vec![of];
    while let Some(node) = stack.pop() {
        if addresses.contains(&(std::ptr::from_ref(node).addr())) {
            continue;
        }
        count = count.saturating_add(1);
        if let super::Node::Branch(branch) = node {
            stack.extend(branch.children.iter().map(|child| &**child));
        }
    }
    count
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
        super::Node::Leaf(leaf) => leaf.len(),
        super::Node::Branch(branch) => branch
            .children
            .iter()
            .map(|child| narrowest(child))
            .min()
            .unwrap_or(0)
            .min(branch.children.len()),
    }
}

fn leaves(node: &super::Node<u32>) -> usize {
    match node {
        super::Node::Leaf(_) => 1,
        super::Node::Branch(branch) => branch.children.iter().map(|child| leaves(child)).sum(),
    }
}

fn widest(node: &super::Node<u32>) -> usize {
    match node {
        super::Node::Leaf(leaf) => leaf.len(),
        super::Node::Branch(branch) => branch
            .children
            .iter()
            .map(|child| widest(child))
            .max()
            .unwrap_or(0)
            .max(branch.children.len()),
    }
}

#[test]
fn a_write_to_a_shared_leaf_shares_the_values_it_leaves() {
    let key = |n: usize| n.to_be_bytes().to_vec();
    let mut map = CowMap::build((0..FILL).map(|n| (key(n), 1_u32)).collect());
    let clone = map.clone();
    map.update(&key(0), |kept| *kept = 2);
    let (super::Node::Leaf(now), super::Node::Leaf(was)) = (&*map.root, &*clone.root) else {
        panic!("one leaf");
    };
    assert_eq!(now.values.shares(&was.values), FILL - 1, "one value copied");
    let found = (read(&map, &key(0)), read(&clone, &key(0)));
    assert_eq!(found, (Some(2), Some(1)));
}
