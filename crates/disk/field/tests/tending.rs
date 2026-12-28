//! Fields, the changes since, and the tree over both, against a map of all
//! that was written and the tree over that.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::Bound;
use std::path::Path;

use oleaph_codec::Order;
use oleaph_crypto::merkle::{Digest, Sealed, Tree};
use oleaph_field::{
    Bounds, FieldError, FieldId, Fields, Merged, Naming, Written, leaves, plant, replant, tend,
};
use proptest::prelude::*;
use {crc32c as _, thiserror as _};

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

const HANDS: NonZeroUsize = NonZeroUsize::new(3).unwrap();

/// What changed since it was merged into a field.
#[derive(Debug, Clone, Default, PartialEq)]
struct Delta(BTreeMap<Vec<u8>, Option<Vec<u8>>>);

impl Delta {
    /// The changes to the keys within `bounds`.
    fn within(&self, bounds: &Bounds) -> Vec<Written> {
        let end = bounds.end().map_or(Bound::Unbounded, Bound::Excluded);
        let within = (Bound::Included(bounds.start()), end);
        let changed = self.0.range::<[u8], _>(within);
        changed
            .map(|(key, held)| (key.clone(), held.as_ref().map(|held| Digest::of(held))))
            .collect()
    }
}

/// What `fields` hold, read leaf by leaf, each after the one before it: a
/// walk that goes round fails here and does not fill the memory.
fn held(fields: &Fields) -> Model {
    let mut held = Model::new();
    for leaf in fields.leaves(Bound::Unbounded) {
        let (key, content) = leaf.unwrap();
        let last = held.last_key_value().map(|(last, _)| last);
        assert!(last.is_none_or(|last| *last < key), "after {last:?}");
        let _none = held.insert(key, content);
    }
    held
}

/// A state whose keys within some bounds are in fields, but for the changes
/// since, and whose others are leaves of the tree alone.
struct State {
    bounds: Bounds,
    fields: Fields,
    delta: Delta,
    tree: Tree,
    model: Model,
    /// The tree as it was before the last writes, and what it held.
    before: Option<(Sealed, Model)>,
}

impl State {
    fn new(dir: &Path, bounds: Bounds) -> Self {
        let fields = Fields::open(dir, bounds.clone(), &[], Naming::WHOLE).unwrap();
        assert_eq!(fields.plots().unwrap(), [], "there are no fields yet");
        Self {
            bounds,
            fields,
            delta: Delta::default(),
            tree: Tree::new(),
            model: Model::new(),
            before: None,
        }
    }

    /// Whether `key` is one of those in fields.
    fn holds(&self, key: &[u8]) -> bool {
        self.bounds.start() <= key && self.bounds.end().is_none_or(|end| key < end)
    }

    /// Writes some keys, each what it holds or none to take it out.
    fn write(&mut self, writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>) {
        self.before = Some((self.tree.seal(), self.model.clone()));
        let mut written = Vec::new();
        for (key, held) in writes {
            let _modelled = match &held {
                Some(held) => self.model.insert(key.clone(), held.clone()),
                None => self.model.remove(&key),
            };
            if self.holds(&key) {
                let digest = held.as_ref().map(|held| Digest::of(held));
                written.push((key.clone(), digest));
                let _was = self.delta.0.insert(key, held);
            } else if let Some(held) = held {
                let _was = self.tree.insert(&key, Digest::of(&held));
            } else {
                let _was = self.tree.remove(&key);
            }
        }
        tend(&mut self.tree, &written, &self.fields, HANDS).unwrap();
    }

    /// Merges the fields at `which` with the changes, while `writes` are
    /// made.
    fn merge(
        &mut self,
        which: std::ops::Range<usize>,
        writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    ) -> Merged {
        let merging = self.fields.merging(which);
        let bounds = merging.bounds().clone();
        let taken: BTreeMap<_, _> = self
            .delta
            .0
            .iter()
            .filter(|(key, _)| {
                key.as_slice() >= bounds.start()
                    && bounds.end().is_none_or(|end| key.as_slice() < end)
            })
            .map(|(key, held)| (key.clone(), held.clone()))
            .collect();
        let still = writes.is_empty();
        self.write(writes);
        let merged = merging.write(taken.clone()).unwrap();
        self.fields.install(&merged).unwrap();
        self.delta
            .0
            .retain(|key, held| taken.get(key) != Some(held));
        let since = self.delta.within(&bounds);
        replant(&mut self.tree, &merged, (&self.fields, &since), HANDS).unwrap();
        for plot in merged.plots().iter().filter(|_| still) {
            let named = self.tree.plot(plot.stand().first());
            assert_eq!(named, Some(plot), "its leaves left the tree");
        }
        merged
    }

    /// Whether it reads as all that was written, and its tree is the tree
    /// over that.
    fn check(&mut self) {
        let whole = tree_over(&self.model);
        assert_eq!(self.tree.root(), whole.root(), "the root");
        assert_eq!(self.tree.len(), whole.len(), "the count");
        let everything = (Bound::Unbounded, Bound::Unbounded);
        let sealed = self.tree.seal();
        let witness = self
            .tree
            .witness_open(&sealed, everything, |plot| leaves(plot, &self.fields).ok());
        assert_eq!(witness, Some(whole.witness(everything)), "the leaves");
        if let Some((before, model)) = &self.before {
            let was = self
                .tree
                .witness_open(before, everything, |plot| leaves(plot, &self.fields).ok());
            let then = tree_over(model).witness(everything);
            // Unless a merge took its files away.
            assert!(was.is_none_or(|was| was == then), "as it was before");
        }
        let fielded = self.model.iter().filter(|(key, _)| self.holds(key));
        for (key, held) in fielded.clone() {
            let read = match self.delta.0.get(key) {
                Some(changed) => changed.clone(),
                None => self.fields.get(key).unwrap(),
            };
            assert_eq!(read.as_ref(), Some(held), "{key:?}");
        }
        let mut merged = held(&self.fields);
        for (key, held) in &self.delta.0 {
            let _was = match held {
                Some(held) => merged.insert(key.clone(), held.clone()),
                None => merged.remove(key),
            };
        }
        assert!(merged.iter().eq(fielded), "in order");
    }
}

/// The tree over `model`.
fn tree_over(model: &Model) -> Tree {
    let mut whole = Tree::new();
    for (key, held) in model {
        let _new = whole.insert(key, Digest::of(held));
    }
    whole
}

/// Writes to keys often close to one another.
fn writes() -> impl Strategy<Value = BTreeMap<Vec<u8>, Option<Vec<u8>>>> {
    let key = proptest::collection::vec(0u8..4, 0..6);
    let held = prop_oneof![
        2 => Just(None),
        5 => proptest::collection::vec(any::<u8>(), 0..200).prop_map(Some),
        1 => (0usize..5_000, any::<u8>()).prop_map(|(len, byte)| Some(vec![byte; len])),
    ];
    proptest::collection::btree_map(key, held, 0..60)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever is written and merged, the state reads as what was written
    /// and its tree is the tree over that; so it does opened again.
    #[test]
    fn a_state_in_fields_is_the_state(
        bounds in prop_oneof![
            Just(Bounds::ALL),
            Just(Bounds::new(vec![1], Some(vec![2]))),
            Just(Bounds::new(vec![2], None)),
        ],
        steps in proptest::collection::vec((writes(), proptest::option::of(writes())), 1..8),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::new(dir.path(), bounds.clone());
        for (writes, merged) in steps {
            state.write(writes);
            state.check();
            if let Some(meanwhile) = merged {
                let _merged = state.merge(0..1, meanwhile);
                state.check();
            }
        }
        let ids: Vec<FieldId> = state.fields.ids().collect();
        state.fields.sweep(&[]).unwrap();
        prop_assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), ids.len());
        let fields = Fields::open(dir.path(), bounds, &ids, Naming::WHOLE).unwrap();
        let mut tree = Tree::new();
        for (key, held) in state.model.iter().filter(|(key, _)| !state.holds(key)) {
            let _new = tree.insert(key, Digest::of(held));
        }
        let since = state.delta.within(&Bounds::ALL);
        plant(&mut tree, (&fields, &since), HANDS).unwrap();
        prop_assert_eq!(tree.root(), state.tree.root());
    }
}

/// Key `at` of many spread over the key space.
fn spread(at: u64) -> Vec<u8> {
    at.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .to_be_bytes()
        .to_vec()
}

/// Keys `range`, each with `byte` some hundred times.
fn some(range: std::ops::Range<u64>, byte: u8) -> BTreeMap<Vec<u8>, Option<Vec<u8>>> {
    range
        .map(|at| (spread(at), Some(vec![byte; 400])))
        .collect()
}

/// A state larger than a field is cut into several, and each is merged on
/// its own.
#[test]
fn fields_are_merged_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..25_000, 1));
    let first = state.merge(0..0, some(25_000..25_100, 2));
    let ids: Vec<FieldId> = state.fields.ids().collect();
    assert_eq!(ids.len(), 4, "about 10 MB");
    assert_eq!(state.delta.0.len(), 100, "those written meanwhile");
    state.write(some(0..300, 3));
    let before = state.fields.clone();
    let middle = state.merge(1..2, some(300..400, 4));
    let now: Vec<FieldId> = state.fields.ids().collect();
    assert_eq!(
        (now[0], &now[2..]),
        (ids[0], &ids[2..]),
        "left as they were"
    );
    assert_ne!(now[1], ids[1], "written anew");
    assert_eq!(middle.bounds(), &before.bounds().nth(1).unwrap());
    state.check();
    let long_ago = state.fields.install(&first);
    assert!(
        matches!(long_ago, Err(FieldError::Stale)),
        "merged long ago"
    );
    let again = state.fields.install(&middle);
    assert!(matches!(again, Err(FieldError::Stale)), "merged already");
    // The one before the merge stays while asked to, and reads as it was.
    state.fields.sweep(&ids).unwrap();
    assert_eq!(
        Fields::open(dir.path(), Bounds::ALL, &ids, Naming::WHOLE)
            .unwrap()
            .ids()
            .count(),
        4
    );
    state.fields.sweep(&[]).unwrap();
    assert!(
        Fields::open(dir.path(), Bounds::ALL, &ids, Naming::WHOLE).is_err(),
        "taken out"
    );
    let key = spread(7);
    assert_eq!(before.get(&key).unwrap(), Some(vec![1; 400]), "still open");
    let partial = Fields::open(dir.path(), Bounds::ALL, &now[..2], Naming::WHOLE);
    assert!(matches!(partial, Err(FieldError::Order)), "not all");
    let wider = Fields::open(
        dir.path(),
        Bounds::new(vec![], Some(vec![9])),
        &now,
        Naming::WHOLE,
    );
    assert!(matches!(wider, Err(FieldError::Order)), "of others too");
    let from: Vec<_> = state
        .fields
        .leaves(Bound::Excluded(&key))
        .take(2)
        .map(|leaf| leaf.unwrap().0)
        .collect();
    let model = held(&state.fields).into_keys();
    let expected: Vec<_> = model.skip_while(|held| *held <= key).take(2).collect();
    assert_eq!(from, expected);
}

/// Fields that do not hold what the tree says do not go into it.
#[test]
fn a_tree_does_not_name_plots_of_something_else() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..100, 1));
    let merged = state.merge(0..0, BTreeMap::new());
    state.write(some(0..10, 2));
    let kept = (&state.fields, &[][..]);
    let replanted = replant(&mut state.tree, &merged, kept, HANDS);
    assert!(matches!(replanted, Err(FieldError::Stale)));
}

/// Splitting fields cuts the one the key is in, and links those after it:
/// both sides hold all they are of, and both are of every key.
#[test]
fn fields_have_an_extent_and_go_when_removed() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    assert!(state.fields.is_empty());
    assert_eq!(state.fields.extent(b"", b"z"), 0, "nothing");
    state.write(some(0..25_000, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    assert!(!state.fields.is_empty());
    let keys: Vec<_> = state.model.keys().cloned().collect();
    let extent = |from: usize, to: usize| state.fields.extent(&keys[from], &keys[to]);
    // Each holds 400 bytes: a part of one field, and one over all of them.
    for (from, to) in [(100_usize, 1_099_usize), (100, 20_099)] {
        let about = u64::try_from(to.abs_diff(from))
            .unwrap()
            .saturating_mul(400);
        let whole = about..about.saturating_add(about >> 2);
        assert!(whole.contains(&extent(from, to)), "{}", extent(from, to));
    }

    let ids: Vec<FieldId> = state.fields.ids().collect();
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let before = files();
    let mut left = state.fields.clone();
    left.clear();
    left.remove(&ids[1..3]).unwrap();
    assert_eq!(files().abs_diff(before), 2, "the two");
}

#[test]
fn split_fields_hold_what_each_side_does() {
    let (dir, right_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..25_000, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    let ids: Vec<FieldId> = state.fields.ids().collect();
    let within = state.fields.bounds().nth(1).unwrap();
    // A key some way into it.
    let (at, _) = state
        .model
        .range(within.start().to_vec()..)
        .nth(100)
        .unwrap();
    let at = at.clone();
    // A file no field is of, left there by another.
    std::fs::write(right_dir.path().join("00000002.field"), "stray").unwrap();
    let none = |bounds| Fields::open(right_dir.path(), bounds, &[], Naming::WHOLE).unwrap();
    let mut narrower = none(Bounds::new(vec![1], None));
    let refused = state.fields.split_off(&at, &mut narrower);
    assert!(matches!(refused, Err(FieldError::Order)), "of other keys");

    let mut right = none(Bounds::ALL);
    state.fields.split_off(&at, &mut right).unwrap();
    let again = state.fields.split_off(&at, &mut right);
    assert!(matches!(again, Err(FieldError::Order)), "it has fields now");
    let right_model = state.model.split_off(&at);
    assert_eq!(held(&state.fields), state.model, "the keys before");
    assert_eq!(held(&right), right_model, "the keys from there on");
    let all: Option<Vec<_>> = right
        .walk(Order::Descending, Bound::Unbounded)
        // One more than there are, so that a walk without an end fails.
        .take(right_model.len() + 1)
        .map(Result::ok)
        .collect();
    assert!(
        all.unwrap().into_iter().rev().eq(right_model.clone()),
        "from the last"
    );
    let least = Bound::Included(&[][..]);
    assert!(right.walk(Order::Descending, least).next().is_none());
    for from in right_model.keys().step_by(5_000) {
        for (start, given) in [
            (Bound::Included(from.as_slice()), 0),
            (Bound::Excluded(from.as_slice()), 1),
        ] {
            let mut expected = right_model.range(from.clone()..).skip(given);
            let first = right.leaves(start).next().transpose().unwrap();
            let expected = expected
                .next()
                .map(|(key, content)| (key.clone(), content.clone()));
            assert_eq!(first, expected, "from there on");
            let back = right.walk(Order::Descending, start).map(Result::unwrap);
            let before = right_model.range(..=from.clone()).rev().skip(given);
            let before = before.map(|(key, content)| (key.clone(), content.clone()));
            assert!(back.eq(before), "from there back");
        }
    }
    assert_eq!(state.fields.ids().next(), Some(ids[0]), "left as it was");
    let linked: Vec<FieldId> = right.ids().skip(1).collect();
    assert_eq!(linked, ids[2..], "linked as they were");
    for (its, fields) in [(&dir, &state.fields), (&right_dir, &right)] {
        let numbers: Vec<FieldId> = fields.ids().collect();
        let opened = Fields::open(its.path(), Bounds::ALL, &numbers, Naming::WHOLE).unwrap();
        assert_eq!(held(&opened), held(fields), "opened again");
    }
    // What it writes next is numbered apart from those linked.
    let merged = right.merging(0..1).write([]).unwrap();
    right.install(&merged).unwrap();
    assert_eq!(held(&right), right_model, "merged");

    right.clear();
    assert_eq!(held(&right), Model::new(), "cleared");
    let mut empty = none(Bounds::ALL);
    right.split_off(&at, &mut empty).unwrap();
    assert_eq!(empty.ids().count(), 0, "there was nothing to split");
}

/// A tree sealed before writes to its plots still shows what they held.
#[test]
fn a_tree_shows_what_its_plots_held_before() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..100, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    state.write(some(0..10, 2));
    state.write(some(5..20, 3));
    let (sealed, model) = state.before.as_ref().unwrap();
    let everything = (Bound::Unbounded, Bound::Unbounded);
    let was = state
        .tree
        .witness_open(sealed, everything, |plot| leaves(plot, &state.fields).ok());
    assert_eq!(was, Some(tree_over(model).witness(everything)));
}

#[test]
fn a_key_written_again_takes_no_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..2000, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    state.write(some(100..103, 2));
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let file = std::fs::File::options()
            .write(true)
            .open(entry.unwrap().path());
        file.unwrap().set_len(0).unwrap();
    }
    let digests = |byte, keys| -> Vec<Written> {
        let digest = |held: Option<Vec<u8>>| held.map(|held| Digest::of(&held));
        let writes = some(keys, byte).into_iter();
        writes.map(|(key, held)| (key, digest(held))).collect()
    };
    let mut tend = |written: &[Written]| tend(&mut state.tree, written, &state.fields, HANDS);
    tend(&digests(3, 100..103)).unwrap();
    tend(&digests(4, 101..102)).unwrap();
    let cold = tend(&digests(3, 103..104));
    assert!(matches!(cold, Err(FieldError::Io(_))), "{cold:?}");
    let mut model = state.model.clone();
    model.extend(
        some(100..103, 3)
            .into_iter()
            .map(|(key, held)| (key, held.unwrap())),
    );
    model.extend(
        some(101..102, 4)
            .into_iter()
            .map(|(key, held)| (key, held.unwrap())),
    );
    assert_eq!(state.tree.root(), tree_over(&model).root());
}
