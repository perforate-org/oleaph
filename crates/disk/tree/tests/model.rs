//! The tree against a `BTreeMap`: whatever is inserted, replaced,
//! removed, checkpointed and opened again, every lookup and range reads
//! as the map does.
#![expect(clippy::unwrap_used, reason = "test code: a failure should panic")]

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::Order;
use oleaph_pages::{Install, PAGE, Pages};
use oleaph_tree::{Change, Life, Removed, Stored, Tally, Tree, TreeError, Upkeep, Value};
use proptest::prelude::*;

/// Lengths that stay in a node, and ones that spill to overflow pages.
const LENGTHS: [usize; 5] = [0, 3, 200, 900, 5000];

#[derive(Debug, Clone)]
enum Op {
    Insert {
        key: Vec<u8>,
        value: Vec<u8>,
    },
    /// Puts bytes in place of the first of a key's value.
    Front {
        key: Vec<u8>,
        first: usize,
        put: Vec<u8>,
        life: Life,
        upkeep: Upkeep,
    },
    /// Puts its own value in place of that of every key between two, each
    /// dead with it.
    Bury {
        from: Vec<u8>,
        to: Vec<u8>,
    },
    /// Sets many keys at once, as [`Tree::update_all`] does.
    All(Vec<(Vec<u8>, Vec<u8>)>),
    Remove {
        key: Vec<u8>,
    },
    Range {
        from: Bound<Vec<u8>>,
        to: Bound<Vec<u8>>,
    },
    /// Copies the tree, inserts into the copy, and has the tree take over
    /// the copy in place of what it removed itself.
    TakeOver {
        key: Vec<u8>,
        value: Vec<u8>,
    },
    /// Checkpoints the store and opens the tree from it again.
    Reopen,
    /// Splits the tree at `at` into a new store, and goes on with the
    /// half above it, or the half below.
    Split {
        at: Vec<u8>,
        above: bool,
    },
}

fn bytes(first: u8, len: usize, fill: u8) -> Vec<u8> {
    let mut bytes = vec![fill; len];
    if let Some(head) = bytes.first_mut() {
        *head = first;
    }
    bytes
}

/// Keys as short as the separators above them, and long ones.
const KEY_LENGTHS: [usize; 5] = [1, 2, 3, 200, 900];

fn key() -> impl Strategy<Value = Vec<u8>> {
    (0..60_u8, prop::sample::select(&KEY_LENGTHS[..]), 0..3_u8)
        .prop_map(|(first, len, fill)| bytes(first, len, fill))
}

fn value() -> impl Strategy<Value = Vec<u8>> {
    (any::<u8>(), prop::sample::select(&LENGTHS[..]))
        .prop_map(|(fill, len)| bytes(fill, len, fill.wrapping_add(1)))
}

/// Keys with values: in their order, or as they come, some of them twice.
fn run() -> impl Strategy<Value = Vec<(Vec<u8>, Vec<u8>)>> {
    let pairs = proptest::collection::vec((key(), value()), 0..40);
    (pairs, any::<bool>()).prop_map(|(mut pairs, sorted)| {
        if sorted {
            pairs.sort();
        }
        pairs
    })
}

/// Has `tree` set the keys of `run` at once, each to all of its value.
fn set_all(tree: &mut Tree, run: &[(Vec<u8>, Vec<u8>)]) {
    let changes = run
        .iter()
        .map(|(key, value)| Ok::<_, TreeError>((key.clone(), Change::whole(value.clone()))));
    tree.update_all(changes).unwrap();
}

fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
    prop_oneof![
        Just(Bound::Unbounded),
        key().prop_map(Bound::Included),
        key().prop_map(Bound::Excluded),
    ]
}

const LIVES: [Life; 2] = [Life::Live, Life::Dead];

const UPKEEPS: [Upkeep; 2] = [Upkeep::None, Upkeep::Due];

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        10 => (key(), value()).prop_map(|(key, value)| Op::Insert { key, value }),
        10 => (key(), 0..9000_usize, value(), prop::sample::select(&LIVES[..]), prop::sample::select(&UPKEEPS[..]))
            .prop_map(|(key, first, put, life, upkeep)| Op::Front { key, first, put, life, upkeep }),
        1 => (key(), key()).prop_map(|(from, to)| Op::Bury { from, to }),
        3 => run().prop_map(Op::All),
        5 => key().prop_map(|key| Op::Remove { key }),
        2 => (bound(), bound()).prop_map(|(from, to)| Op::Range { from, to }),
        1 => (key(), value()).prop_map(|(key, value)| Op::TakeOver { key, value }),
        1 => Just(Op::Reopen),
        1 => (key(), any::<bool>()).prop_map(|(at, above)| Op::Split { at, above }),
    ];
    proptest::collection::vec(op, 1..300)
}

fn reopen(tree: Tree, dir: &Path) -> Tree {
    let mut pages = tree.into_pages().unwrap();
    let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
    drop(pages);
    Tree::open(Pages::open(dir).unwrap()).unwrap()
}

/// How many bytes a key and its value hold, together.
fn entry_len(key: &[u8], value: &[u8]) -> u64 {
    u64::try_from(key.len().checked_add(value.len()).unwrap()).unwrap()
}

/// How many bytes the keys and values of `model` hold, together.
fn held_bytes(model: &BTreeMap<Vec<u8>, Vec<u8>>) -> u64 {
    model.iter().map(|(key, value)| entry_len(key, value)).sum()
}

/// Weighs a tally by its bytes, or by its entries.
const WEIGHTS: [fn(Tally) -> u64; 2] = [Tally::bytes, Tally::count];

/// `reaching` finds, by each of [`WEIGHTS`], the key at which the
/// entries of `model` up to it reach a weight, at each weight they reach
/// and one past it, and none past them all.
fn reaches_as_the_map(
    model: &BTreeMap<Vec<u8>, Vec<u8>>,
    reaching: impl Fn(fn(Tally) -> u64, u64) -> Result<Option<Vec<u8>>, TreeError>,
) -> Result<(), TestCaseError> {
    let reaching = |weight, target| {
        reaching(weight, target).map_err(|error| TestCaseError::fail(error.to_string()))
    };
    for weight in WEIGHTS {
        let mut before = 0_u64;
        for (key, value) in model {
            let one = weight(Tally::new((1, 1, 0), entry_len(key, value)));
            let after = before.checked_add(one).unwrap();
            prop_assert_eq!(reaching(weight, after)?, Some(key.clone()), "at {}", after);
            if one > 0 {
                let past = before.checked_add(1).unwrap();
                prop_assert_eq!(reaching(weight, past)?, Some(key.clone()), "at {}", past);
            }
            before = after;
        }
        if !model.is_empty() {
            let past = before.checked_add(1).unwrap();
            prop_assert_eq!(reaching(weight, past)?, None, "past them all");
        }
    }
    Ok(())
}

/// `was` with `put` in place of its first `first` bytes.
fn fronted(was: Option<&[u8]>, first: usize, put: &[u8]) -> Vec<u8> {
    let rest = was.and_then(|was| was.get(first..)).unwrap_or_default();
    [put, rest].concat()
}

/// Has `tree` put bytes in place of the first of `key`'s value, which is
/// `was`, once it has read those.
fn put_front(
    tree: &mut Tree,
    key: &[u8],
    was: Option<&[u8]>,
    (first, put): (usize, Vec<u8>),
    (life, upkeep): (Life, Upkeep),
) -> Stored {
    let change = |value: Option<&mut Value<'_>>| {
        assert_eq!(value.is_some(), was.is_some(), "whether it has one");
        if let (Some(value), Some(was)) = (value, was) {
            assert_eq!(value.len(), was.len(), "its length");
            assert_eq!(value.is_empty(), was.is_empty(), "whether it is empty");
            assert_eq!(
                value.front(first)?,
                was.get(..first).unwrap_or(was),
                "its front"
            );
        }
        Ok::<_, TreeError>(Change::front(first, put).being(life).needing(upkeep))
    };
    tree.update(key, change).unwrap()
}

/// The live entries of `tree` between two bounds are those of `want` that
/// `dead` does not name, and the due ones those that `due` does, either way.
fn told_as_the_map(
    tree: &Tree,
    (from, to): (&Bound<Vec<u8>>, &Bound<Vec<u8>>),
    want: &[(Vec<u8>, Vec<u8>)],
    (dead, due): (&BTreeSet<Vec<u8>>, &BTreeSet<Vec<u8>>),
) -> Result<(), TestCaseError> {
    let mut live: Vec<_> = want.iter().filter(|(key, _)| !dead.contains(key)).collect();
    let mut due: Vec<_> = want.iter().filter(|(key, _)| due.contains(key)).collect();
    for order in [Order::Ascending, Order::Descending] {
        let walk = || tree.walk(order, as_ref(from), as_ref(to));
        for (walked, told) in [(walk().live(), &mut live), (walk().due(), &mut due)] {
            let read: Result<Vec<_>, _> = walked.collect();
            let read = read.map_err(|error| TestCaseError::fail(error.to_string()))?;
            prop_assert_eq!(
                read.iter().collect::<Vec<_>>(),
                told.as_slice(),
                "{:?}",
                order
            );
            told.reverse();
        }
    }
    Ok(())
}

fn as_ref(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    bound.as_ref().map(Vec::as_slice)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        max_shrink_iters: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_tree_reads_as_the_map(ops in ops()) {
        let dir = tempfile::tempdir().unwrap();
        let mut path = dir.path().join("0");
        let mut tree = Tree::open(Pages::open(&path).unwrap()).unwrap();
        let mut model = BTreeMap::new();
        let mut dead = BTreeSet::new();
        let mut due = BTreeSet::new();
        let mut splits = 0_u32;
        for op in ops {
            match op {
                Op::Insert { key, value } => {
                    let stored = tree.insert(&key, &value).unwrap();
                    let _was = (dead.remove(&key), due.remove(&key));
                    let want = if model.insert(key, value).is_some() {
                        Stored::Replaced
                    } else {
                        Stored::Added
                    };
                    prop_assert_eq!(stored, want);
                }
                Op::Front { key, first, put, life, upkeep } => {
                    let was = model.get(&key).cloned();
                    let want = fronted(was.as_deref(), first, &put);
                    let stored = put_front(&mut tree, &key, was.as_deref(), (first, put), (life, upkeep));
                    prop_assert_eq!(stored == Stored::Replaced, was.is_some());
                    let _was = match life {
                        Life::Dead => dead.insert(key.clone()),
                        Life::Live | _ => dead.remove(&key),
                    };
                    let _listed = match upkeep {
                        Upkeep::Due => due.insert(key.clone()),
                        Upkeep::None | _ => due.remove(&key),
                    };
                    let _old = model.insert(key, want);
                }
                Op::Bury { from, to } => {
                    for (key, value) in model.range(from.clone()..to.max(from)) {
                        let whole = |_: Option<&mut Value<'_>>| {
                            Ok::<_, TreeError>(Change::whole(value.clone()).being(Life::Dead))
                        };
                        prop_assert_eq!(tree.update(key, whole).unwrap(), Stored::Replaced);
                        let _was = (dead.insert(key.clone()), due.remove(key));
                    }
                }
                Op::All(run) => {
                    set_all(&mut tree, &run);
                    for (key, value) in run {
                        let _was = (dead.remove(&key), due.remove(&key));
                        let _old = model.insert(key, value);
                    }
                }
                Op::Remove { key } => {
                    let removed = tree.remove(&key).unwrap();
                    let _was = (dead.remove(&key), due.remove(&key));
                    let want = if model.remove(&key).is_some() {
                        Removed::Removed
                    } else {
                        Removed::Absent
                    };
                    prop_assert_eq!(removed, want);
                }
                Op::Range { from, to } => {
                    let read: Vec<_> = tree
                        .range(as_ref(&from), as_ref(&to))
                        .collect::<Result<_, _>>()
                        .unwrap();
                    let crossed = match (&from, &to) {
                        (Bound::Included(a) | Bound::Excluded(a), Bound::Included(b) | Bound::Excluded(b)) => a > b || (a == b && !matches!((&from, &to), (Bound::Included(_), Bound::Included(_)))),
                        _ => false,
                    };
                    let want: Vec<_> = if crossed {
                        Vec::new()
                    } else {
                        model
                            .range::<Vec<u8>, _>((from.clone(), to.clone()))
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect()
                    };
                    prop_assert_eq!(read, want.as_slice());
                    let tally = tree.tally_between(as_ref(&from), as_ref(&to)).unwrap();
                    let live = want.iter().filter(|(key, _)| !dead.contains(key)).count();
                    let is_due = want.iter().filter(|(key, _)| due.contains(key)).count();
                    let counts = [want.len(), live, is_due].map(|count| u64::try_from(count).unwrap());
                    let held = want.iter().map(|(key, value)| entry_len(key, value)).sum();
                    prop_assert_eq!(tally, Tally::new(counts.into(), held), "{:?}..{:?}", from, to);
                    if !crossed {
                        told_as_the_map(&tree, (&from, &to), &want, (&dead, &due))?;
                    }
                    let mut back: Vec<_> = tree
                        .walk(Order::Descending, as_ref(&from), as_ref(&to))
                        .collect::<Result<_, _>>()
                        .unwrap();
                    if !crossed {
                        back.reverse();
                        prop_assert_eq!(back, want, "from the last back");
                    }
                }
                Op::TakeOver { key, value } => {
                    let mut copy = tree.share();
                    let _stored = copy.insert(&key, &value).unwrap();
                    for gone in model.keys() {
                        let _removed = tree.remove(gone).unwrap();
                    }
                    let was = tree.take_over(copy).unwrap();
                    prop_assert_eq!(was.get(&key).unwrap(), None, "as it was");
                    let _was = (dead.remove(&key), due.remove(&key));
                    let _old = model.insert(key, value);
                }
                Op::Reopen => tree = reopen(tree, &path),
                Op::Split { at, above } => {
                    splits = splits.checked_add(1).unwrap();
                    let into = dir.path().join(splits.to_string());
                    let right = tree.split_off(&at, Tree::open(Pages::open(&into).unwrap()).unwrap()).unwrap();
                    let high = model.split_off(&at);
                    let high_dead = dead.split_off(&at);
                    let high_due = due.split_off(&at);
                    reaches_as_the_map(&model, |weight, target| tree.reaching(weight, target))?;
                    prop_assert_eq!(tree.tally().count(), u64::try_from(model.len()).unwrap(), "below");
                    prop_assert_eq!(right.tally().count(), u64::try_from(high.len()).unwrap(), "above");
                    if above {
                        (tree, model, dead, due, path) = (right, high, high_dead, high_due, into);
                    }
                }
            }
            prop_assert_eq!(tree.len(), u64::try_from(model.len()).unwrap());
            prop_assert_eq!(tree.tally().bytes(), held_bytes(&model));
            let live = model.len().checked_sub(dead.len()).unwrap();
            prop_assert_eq!(tree.tally().live(), u64::try_from(live).unwrap());
            prop_assert_eq!(tree.tally().due(), u64::try_from(due.len()).unwrap());
            prop_assert_eq!(tree.is_empty(), model.is_empty());
        }
        for (key, value) in &model {
            prop_assert_eq!(tree.get(key).unwrap(), Some(value.clone()));
        }
        prop_assert_eq!(tree.get(b"\xff\xff").unwrap(), None);
        let opened: Result<BTreeMap<_, _>, _> = tree
            .range(Bound::Unbounded, Bound::Unbounded)
            .values()
            .map(|entry| entry.and_then(|(key, value)| Ok((key, value.into_bytes()?))))
            .collect();
        prop_assert_eq!(&opened.unwrap(), &model, "each value opened by itself");
        reaches_as_the_map(&model, |weight, target| tree.reaching(weight, target))?;
    }
}

/// Keys set at once in their order fill their leaves as they do one by one,
/// and those before one that fails are set.
#[test]
fn keys_set_at_once_take_the_pages_they_do_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let open = |name| Tree::open(Pages::open(&dir.path().join(name)).unwrap()).unwrap();
    let (mut single, mut whole) = (open("single"), open("whole"));
    let keys = || (0..3000_u32).map(|n| n.to_be_bytes().to_vec());
    // Some lie past them, and some before, when they come.
    for tree in [&mut single, &mut whole] {
        for key in [0_u32, 5000, 6000] {
            let _stored = tree.insert(&key.to_be_bytes(), &[1; 900]).unwrap();
        }
    }
    for key in keys() {
        let _stored = single.insert(&key, &[7; 40]).unwrap();
    }
    let changes = keys().map(|key| Ok((key, Change::whole(vec![7; 40]))));
    let failed = [
        Err(TreeError::TooLong(1)),
        Ok((vec![9], Change::whole(Vec::new()))),
    ];
    let ended = whole.update_all(changes.chain(failed));
    assert!(matches!(ended, Err(TreeError::TooLong(1))), "{ended:?}");
    assert_eq!(whole.tally(), single.tally());
    let all = |tree: &Tree| -> Vec<_> {
        let range = tree.range(Bound::Unbounded, Bound::Unbounded);
        range.map(Result::unwrap).collect()
    };
    assert_eq!(all(&whole), all(&single));
    let [whole, single] = [whole, single].map(|tree| tree.into_pages().unwrap().end());
    assert_eq!(whole, single, "pages");
}

/// Removing every key gives every page back: inserting them again uses
/// no new ones.
#[test]
fn removed_pages_are_used_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    let keys: Vec<Vec<u8>> = (0..400_u32).map(|n| n.to_be_bytes().repeat(100)).collect();
    let mut first = None;
    for _ in 0..3 {
        for key in &keys {
            assert_eq!(tree.insert(key, &[7; 2000]).unwrap(), Stored::Added);
        }
        let mut pages = tree.into_pages().unwrap();
        let end = *first.get_or_insert_with(|| pages.end());
        assert_eq!(pages.end(), end, "no new pages");
        let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
        pages
            .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
        tree = Tree::open(pages).unwrap();
        for key in &keys {
            assert_eq!(tree.remove(key).unwrap(), Removed::Removed);
        }
        assert!(tree.is_empty(), "emptied");
    }
}

/// However many fronts are put in place of each other, a value takes a page
/// more than it fills at most, and all of them come back when it goes.
#[test]
fn fronts_leave_no_pages_half_full() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    let mut len = 0;
    for put in (0..200).map(|n| 600 + n * 37 % 3000) {
        // Four bytes go for each front, as a count kept there would.
        let front = |_: Option<&mut Value<'_>>| Ok::<_, TreeError>(Change::front(4, vec![6; put]));
        let _stored = tree.update(b"long", front).unwrap();
        len = usize::max(len, 4) - 4 + put;
        assert_eq!(tree.value(b"long").unwrap().unwrap().len(), len);
    }
    assert_eq!(tree.get(b"long").unwrap(), Some(vec![6; len]));
    let pages = tree.into_pages().unwrap();
    // The head, the leaf and the pages it let go of on the way.
    let most = u64::try_from(len.div_ceil(OVERFLOW)).unwrap() + 6;
    assert!(pages.end() <= most, "{} pages, {most} at most", pages.end());
}

/// Bytes a key or value keeps in its node, and bytes an overflow page
/// holds.
const KEY_INLINE: usize = 256;
const VALUE_INLINE: usize = 1080;
const OVERFLOW: usize = 4096 - 11;

/// How many pages a fresh tree uses after it stores one entry.
fn pages_for(key: usize, value: usize) -> u64 {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    assert_eq!(
        tree.insert(&vec![1; key], &vec![2; value]).unwrap(),
        Stored::Added,
        "a new key"
    );
    assert_eq!(
        tree.get(&vec![1; key]).unwrap(),
        Some(vec![2; value]),
        "reads back"
    );
    tree.into_pages().unwrap().end()
}

/// The head and the root leaf take two pages; what does not stay in the
/// node takes whole overflow pages.
#[test]
fn what_does_not_fit_a_node_fills_overflow_pages() {
    assert_eq!(pages_for(KEY_INLINE, VALUE_INLINE), 2, "all inline");
    assert_eq!(
        pages_for(KEY_INLINE, VALUE_INLINE + OVERFLOW),
        3,
        "a full page"
    );
    assert_eq!(
        pages_for(KEY_INLINE, VALUE_INLINE + OVERFLOW + 1),
        4,
        "a byte over"
    );
    assert_eq!(
        pages_for(KEY_INLINE, VALUE_INLINE + 1),
        3,
        "a byte over all inline: all of it in a page"
    );
    assert_eq!(
        pages_for(KEY_INLINE, 2 * OVERFLOW + 100),
        4,
        "what whole pages leave stays inline"
    );
    assert_eq!(pages_for(KEY_INLINE + OVERFLOW, 1), 3, "a long key");
    assert_eq!(
        pages_for(KEY_INLINE + OVERFLOW + 1, 1),
        4,
        "a key a byte longer"
    );
}

/// A tree three levels deep, emptied from either end and from the
/// middle, reads right at every step.
#[test]
fn a_deep_tree_empties_from_either_end() {
    let keys: Vec<Vec<u8>> = (0..600_u32)
        .map(|n| [vec![9; 300], n.to_be_bytes().to_vec()].concat())
        .collect();
    let orders: [Vec<usize>; 3] = [
        (0..keys.len()).collect(),
        (0..keys.len()).rev().collect(),
        (0..keys.len()).map(|n| (n * 7) % keys.len()).collect(),
    ];
    for order in orders {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        let mut model = BTreeMap::new();
        for key in &keys {
            assert_eq!(tree.insert(key, &[3; 900]).unwrap(), Stored::Added);
            let _old = model.insert(key.clone(), vec![3; 900]);
        }
        // Its branches split too: their halves tally what is below them.
        reaches_as_the_map(&model, |weight, target| tree.reaching(weight, target)).unwrap();
        for (step, &index) in order.iter().enumerate() {
            let key = &keys[index];
            assert_eq!(tree.remove(key).unwrap(), Removed::Removed);
            let _gone = model.remove(key);
            if step % 50 == 0 {
                let read: Vec<_> = tree
                    .range(Bound::Unbounded, Bound::Unbounded)
                    .collect::<Result<_, _>>()
                    .unwrap();
                let want: Vec<_> = model.clone().into_iter().collect();
                assert_eq!(read, want, "after {step} removals");
                reaches_as_the_map(&model, |weight, target| tree.reaching(weight, target)).unwrap();
            }
            assert_eq!(tree.get(key).unwrap(), None, "removed");
        }
        assert!(tree.is_empty(), "emptied");
    }
}

/// A split copies no entry, and each half uses the pages of the half it
/// let go of again before it takes new ones, through checkpoints and
/// reopenings.
#[test]
fn a_split_tree_uses_the_pages_it_let_go_of_again() {
    let dir = tempfile::tempdir().unwrap();
    let [left_dir, right_dir] = ["left", "right"].map(|name| dir.path().join(name));
    let mut tree = Tree::open(Pages::open(&left_dir).unwrap()).unwrap();
    let mut model = BTreeMap::new();
    for n in 0..2000 {
        let _stored = tree.insert(&spread_key(n), &spread_value(n)).unwrap();
        let _old = model.insert(spread_key(n), spread_value(n));
    }
    checkpoint(&mut tree);
    let at = spread_key(700);
    let right = tree
        .split_off(&at, Tree::open(Pages::open(&right_dir).unwrap()).unwrap())
        .unwrap();
    let high = model.split_off(&at);
    uses_its_pages_again(tree, &left_dir, model, 700..2000);
    uses_its_pages_again(right, &right_dir, high, 0..700);
}

fn spread_key(n: u32) -> Vec<u8> {
    [vec![5; 100], n.to_be_bytes().to_vec()].concat()
}

/// Values of several lengths, some with an overflow page and some with
/// a chain of them.
fn spread_value(n: u32) -> Vec<u8> {
    let len = if n % 5 == 4 {
        9000
    } else {
        600_u32
            .checked_add((n % 7).checked_mul(300).unwrap())
            .unwrap()
    };
    vec![u8::try_from(n % 251).unwrap(); usize::try_from(len).unwrap()]
}

/// The tree `half` of a split, kept in `dir` and holding `held`, takes
/// few new pages for as many entries, as long, as it let go of: those
/// of `let_go`, under other keys.
fn uses_its_pages_again(
    half: Tree,
    dir: &Path,
    mut held: BTreeMap<Vec<u8>, Vec<u8>>,
    let_go: std::ops::Range<u32>,
) {
    let (mut half, before) = end_of(reopen(half, dir));
    for n in let_go {
        let key = spread_key(n.checked_add(10_000).unwrap());
        let _stored = half.insert(&key, &spread_value(n)).unwrap();
        let _old = held.insert(key, spread_value(n));
    }
    let (half, after) = end_of(reopen(half, dir));
    let read: Vec<_> = half
        .range(Bound::Unbounded, Bound::Unbounded)
        .collect::<Result<_, _>>()
        .unwrap();
    let want: Vec<_> = held.clone().into_iter().collect();
    assert_eq!(read, want, "reads as its half and what was added");
    reaches_as_the_map(&held, |weight, target| half.reaching(weight, target)).unwrap();
    assert!(
        after <= before.saturating_add(before >> 6),
        "no new pages: {before} then {after}"
    );
}

/// `tree` again, and one past the highest page its store wrote.
fn end_of(tree: Tree) -> (Tree, u64) {
    let pages = tree.into_pages().unwrap();
    let end = pages.end();
    (Tree::open(pages).unwrap(), end)
}

/// Checkpoints `tree`'s store in place, with how many keys it holds as
/// its meta, folding its files when enough piled up.
fn checkpoint(tree: &mut Tree) {
    let meta = tree.len().to_le_bytes().to_vec();
    let mut checkpoints = tree.checkpoints();
    let written = checkpoints.freeze(meta).unwrap().unwrap().write().unwrap();
    checkpoints.install(written).unwrap();
    if let Some(merging) = checkpoints.merging() {
        checkpoints.install_merge(merging.write().unwrap()).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        max_shrink_iters: 256,
        ..ProptestConfig::default()
    })]

    /// A checkpoint of the tree, held, reads as the map did then, while
    /// the tree goes on changing, checkpointing and folding its files.
    #[test]
    fn a_checkpointed_tree_reads_as_the_map_did(ops in ops()) {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        prop_assert!(tree.checkpointed_tree().unwrap().is_none(), "none yet");
        let mut model = BTreeMap::new();
        let mut held = Vec::new();
        for op in ops {
            match op {
                Op::Insert { key, value } => {
                    let _stored = tree.insert(&key, &value).unwrap();
                    let _old = model.insert(key, value);
                }
                Op::Front { key, first, put, life, upkeep } => {
                    let was = model.get(&key).cloned();
                    let want = fronted(was.as_deref(), first, &put);
                    let _stored = put_front(&mut tree, &key, was.as_deref(), (first, put), (life, upkeep));
                    let _old = model.insert(key, want);
                }
                Op::All(run) => {
                    set_all(&mut tree, &run);
                    model.extend(run);
                }
                Op::Remove { key } => {
                    let _removed = tree.remove(&key).unwrap();
                    let _old = model.remove(&key);
                }
                Op::TakeOver { key, value } => {
                    let mut copy = tree.share();
                    let _stored = copy.insert(&key, &value).unwrap();
                    let was = tree.take_over(copy).unwrap();
                    let read = was.get(&key).unwrap();
                    prop_assert_eq!(read.as_ref(), model.get(&key), "as it was");
                    let _old = model.insert(key, value);
                }
                Op::Range { .. } | Op::Bury { .. } | Op::Reopen | Op::Split { .. } => {
                    checkpoint(&mut tree);
                    held.push((tree.checkpointed_tree().unwrap().unwrap(), model.clone()));
                }
            }
        }
        for (checkpointed, then) in &held {
            let read: Vec<_> = checkpointed
                .range(Bound::Unbounded, Bound::Unbounded)
                .collect::<Result<_, _>>()
                .unwrap();
            let want: Vec<_> = then.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            prop_assert_eq!(read, want);
            prop_assert_eq!(checkpointed.len(), u64::try_from(then.len()).unwrap());
            prop_assert_eq!(checkpointed.tally().bytes(), held_bytes(then));
            let count = checkpointed.len().to_le_bytes();
            prop_assert_eq!(checkpointed.meta(), count.as_slice(), "its meta");
            prop_assert_eq!(checkpointed.is_empty(), then.is_empty());
            reaches_as_the_map(then, |weight, target| checkpointed.reaching(weight, target))?;
            for (key, value) in then {
                prop_assert_eq!(checkpointed.get(key).unwrap(), Some(value.clone()));
            }
        }
    }
}

/// How many pages a fresh tree uses after it stores `keys` entries of
/// 200 bytes each, their keys in `order`.
fn pages_after(keys: impl Iterator<Item = u32>) -> u64 {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    for key in keys {
        let _stored = tree.insert(&key.to_be_bytes(), &[7; 200]).unwrap();
    }
    tree.into_pages().unwrap().end()
}

/// Keys added in order fill the leaves they leave behind; added
/// backwards, each split leaves a half that no key comes to again.
#[test]
fn keys_added_in_order_fill_their_leaves() {
    // 4000 entries of 4 + 4 + 4 + 200 bytes: 207 full pages.
    let ascending = pages_after(0..4000);
    let descending = pages_after((0..4000).rev());
    assert!(ascending < 230, "in order: {ascending} pages");
    assert!(descending > 380, "backwards: {descending} pages");
}

/// A store checkpointed before a tree wrote to it holds no tree.
#[test]
fn a_checkpoint_from_before_the_tree_holds_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
    let tree = Tree::open(pages).unwrap();
    assert!(tree.checkpointed_tree().unwrap().is_none());
}

#[test]
fn a_tree_keeps_as_many_pages_in_memory_as_it_may() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    for n in 0..1000 {
        let _new = tree.insert(&spread_key(n), &spread_value(n)).unwrap();
    }
    tree = reopen(tree, dir.path());
    let page = u64::try_from(PAGE).unwrap();
    let read = |of: &Tree| {
        for n in 0..1000 {
            assert!(of.get(&spread_key(n)).unwrap().is_some());
        }
        of.cached()
    };
    assert!(read(&tree) > 2 * page);
    tree.cache_at_most(2 * page);
    assert_eq!(tree.cached(), 2 * page);
    assert_eq!(read(&tree), 2 * page, "no more from then on");
}

#[test]
fn the_files_of_many_checkpoints_are_merged_into_few() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    for n in 0..24 {
        let _new = tree.insert(&spread_key(n), &spread_value(n)).unwrap();
        checkpoint(&mut tree);
    }
    let files = std::fs::read_dir(dir.path()).unwrap().count();
    assert!(files < 10, "24 checkpoints in {files} files");
}

#[test]
fn a_checkpoint_that_was_given_up_is_followed_by_one_with_all_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    assert_eq!(tree.checkpointed(), None, "none yet");
    let _first = tree.insert(b"first", b"1").unwrap();
    let given_up = tree.checkpoints().freeze(b"one".to_vec()).unwrap();
    drop(given_up.unwrap());
    let again = tree.checkpoints().freeze(b"two".to_vec()).unwrap();
    assert!(again.is_none(), "one at a time");
    tree.checkpoints().thaw();
    let _second = tree.insert(b"second", b"2").unwrap();
    checkpoint(&mut tree);
    let meta = 2_u64.to_le_bytes();
    assert_eq!(tree.checkpointed(), Some(&meta[..]), "the meta given");
    drop(tree);
    let reopened = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    assert_eq!(reopened.checkpointed(), Some(&meta[..]));
    assert_eq!(reopened.get(b"first").unwrap().as_deref(), Some(&b"1"[..]));
    assert_eq!(reopened.get(b"second").unwrap().as_deref(), Some(&b"2"[..]));
}

#[test]
fn a_store_whose_directory_moved_is_checkpointed_where_it_is_now() {
    let root = tempfile::tempdir().unwrap();
    let (from, to) = (root.path().join("from"), root.path().join("to"));
    let mut tree = Tree::open(Pages::open(&from).unwrap()).unwrap();
    std::fs::rename(&from, &to).unwrap();
    tree.checkpoints().moved(&from, &to);
    let _new = tree.insert(b"key", b"value").unwrap();
    checkpoint(&mut tree);
    assert!(!from.exists(), "nothing is written where it was");
    let reopened = Tree::open(Pages::open(&to).unwrap()).unwrap();
    assert_eq!(
        reopened.get(b"key").unwrap().as_deref(),
        Some(&b"value"[..])
    );
}

#[test]
fn a_store_tells_how_far_its_merges_are_behind() {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    for at in 0..36_u8 {
        let _stored = tree.insert(&[at], &[at]).unwrap();
        let mut checkpoints = tree.checkpoints();
        let frozen = checkpoints.freeze(Vec::new()).unwrap().unwrap();
        checkpoints.install(frozen.write().unwrap()).unwrap();
    }
    assert_eq!(tree.checkpoints().strain(), 500, "36, where 24 are many");
}
