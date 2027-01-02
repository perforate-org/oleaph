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

use oleaph_codec::{Order, Reader};
use oleaph_crypto::merkle::{Digest, Sealed, Tree};
use oleaph_field::{
    Bounds, FieldError, FieldId, Fields, Leaf, Merged, Merging, Naming, StripName, Written, cut,
    leaves, plant, replant, tend,
};
use proptest::prelude::*;
use {crc32c as _, parking_lot as _, thiserror as _};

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
    let digests = held
        .iter()
        .map(|(key, held)| (key.clone(), Digest::of(held)));
    let named = fields.digests(Bound::Unbounded).map(Result::unwrap);
    assert!(named.eq(digests), "what names each");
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
        self.merge_all(self.fields.merging(which), writes)
    }

    /// Merges what `merging` is of, while `writes` are made.
    fn merge_all(
        &mut self,
        merging: Merging,
        writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    ) -> Merged {
        let bounds = merging.bounds();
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
        self.take(merged.freed().to_vec());
        let since = self.delta.within(&bounds);
        replant(&mut self.tree, &merged, (&self.fields, &since), HANDS).unwrap();
        for plot in merged.plots().iter().filter(|_| still) {
            let named = self.tree.plot(plot.stand().first());
            assert_eq!(named, Some(plot), "its leaves left the tree");
        }
        merged
    }

    /// Keeps `freed`, leaves in no field any more, unless they changed since.
    fn take(&mut self, freed: Vec<Leaf>) {
        for (key, held) in freed {
            let _kept = self.delta.0.entry(key).or_insert(Some(held));
        }
    }

    /// Hands on what it holds from `at` on, a key it is of, to a state whose
    /// files are in `dir`, and none of the keys that are in no field.
    fn split(&mut self, at: &[u8], dir: &Path) -> Self {
        let (fields, freed) = self.fields.split_off(at).unwrap();
        self.take(freed);
        let handed = cut(&mut self.tree, at, &self.fields).unwrap();
        self.before = None;
        let mut model = self.model.split_off(at);
        let end = self.bounds.end();
        self.model
            .extend(end.map_or_else(Model::new, |end| model.split_off(end)));
        let fields = fields.moved(dir).unwrap();
        let delta = Delta(self.delta.0.split_off(at));
        let mut tree = Tree::new();
        plant(&mut tree, (&fields, &delta.within(&Bounds::ALL)), HANDS).unwrap();
        assert_eq!(handed.root(), tree.root(), "it goes along");
        Self {
            bounds: self.bounds.clone(),
            fields,
            delta,
            tree: handed,
            model,
            before: None,
        }
    }

    /// Whether its files, opened again by their names in `dir`, make the same
    /// tree.
    fn check_opened(&self, dir: &Path) {
        self.fields.sweep(&[]).unwrap();
        let mut written = Vec::new();
        for name in self.fields.names() {
            name.encode(&mut written).unwrap();
        }
        let mut reader = Reader::new(&written);
        let names: Vec<_> = self
            .fields
            .ids()
            .map(|_| StripName::decode(&mut reader).unwrap())
            .collect();
        reader.finish().unwrap();
        let fields = Fields::open(dir, self.bounds.clone(), &names, Naming::WHOLE).unwrap();
        assert_eq!(held(&fields), held(&self.fields), "opened again");
        let mut tree = Tree::new();
        for (key, held) in self.model.iter().filter(|(key, _)| !self.holds(key)) {
            let _new = tree.insert(key, Digest::of(held));
        }
        let since = self.delta.within(&Bounds::ALL);
        plant(&mut tree, (&fields, &since), HANDS).unwrap();
        assert_eq!(tree.root(), self.tree.root(), "the tree over them");
    }

    /// Whether it reads as all that was written, and its tree is the tree
    /// over that.
    fn check(&mut self) {
        let whole = tree_over(&self.model);
        assert_eq!(self.tree.root(), whole.root(), "the root");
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

/// Keys often close to one another.
fn key() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(0u8..4, 0..6)
}

/// Writes to such keys.
fn writes() -> impl Strategy<Value = BTreeMap<Vec<u8>, Option<Vec<u8>>>> {
    let held = prop_oneof![
        2 => Just(None),
        5 => proptest::collection::vec(any::<u8>(), 0..200).prop_map(Some),
        1 => (0usize..5_000, any::<u8>()).prop_map(|(len, byte)| Some(vec![byte; len])),
    ];
    proptest::collection::btree_map(key(), held, 0..60)
}

/// The writes made during a merge, which field it is of, and up to which key
/// if not all of it.
type Merge = (
    BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    prop::sample::Index,
    Option<Vec<u8>>,
);

fn merge() -> impl Strategy<Value = Merge> {
    (
        writes(),
        any::<prop::sample::Index>(),
        proptest::option::of(key()),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Whatever is written and merged, the state reads as what was written
    /// and its tree is the tree over that; so it does opened again, and so do
    /// both sides once it split.
    #[test]
    fn a_state_in_fields_is_the_state(
        bounds in prop_oneof![
            Just(Bounds::ALL),
            Just(Bounds::new(vec![1], Some(vec![2]))),
            Just(Bounds::new(vec![2], None)),
        ],
        steps in proptest::collection::vec((writes(), proptest::option::of(merge())), 1..8),
        at in key(),
        after in (writes(), merge()),
    ) {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut state = State::new(dir.path(), bounds);
        let step = |side: &mut State, (written, merged): (_, Option<Merge>)| {
            side.write(written);
            side.check();
            if let Some((meanwhile, which, until)) = merged {
                let which = which.index(side.fields.ids().count().max(1));
                let merging = side.fields.merging(which..which.saturating_add(1));
                let merging = match until {
                    Some(until) => merging.until(until),
                    None => merging,
                };
                let _merged = side.merge_all(merging, meanwhile);
                side.check();
            }
        };
        for of in steps {
            step(&mut state, of);
        }
        state.check_opened(dir.path());
        if state.holds(&at) && !state.fields.is_empty() {
            let mut right = state.split(&at, other.path());
            state.check_opened(dir.path());
            right.check_opened(other.path());
            let (writes, merged) = after;
            for (its, is_left) in [(&mut state, true), (&mut right, false)] {
                its.check();
                let mut writes = writes.clone();
                writes.retain(|key, _| its.holds(key) && (*key < at) == is_left);
                let (mut meanwhile, which, until) = merged.clone();
                meanwhile.retain(|key, _| its.holds(key) && (*key < at) == is_left);
                step(its, (writes, Some((meanwhile, which, until))));
            }
        }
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
    let names = |of: &[FieldId]| -> Vec<StripName> { of.iter().map(|id| (*id).into()).collect() };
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
        Fields::open(dir.path(), Bounds::ALL, &names(&ids), Naming::WHOLE)
            .unwrap()
            .ids()
            .count(),
        4
    );
    state.fields.sweep(&[]).unwrap();
    assert!(
        Fields::open(dir.path(), Bounds::ALL, &names(&ids), Naming::WHOLE).is_err(),
        "taken out"
    );
    let key = spread(7);
    assert_eq!(before.get(&key).unwrap(), Some(vec![1; 400]), "still open");
    let partial = Fields::open(dir.path(), Bounds::ALL, &names(&now[..2]), Naming::WHOLE);
    assert!(matches!(partial, Err(FieldError::Order)), "not all");
    let wider = Fields::open(
        dir.path(),
        Bounds::new(vec![], Some(vec![9])),
        &names(&now),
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

/// A merge may leave the last field the keys from one of its own on.
#[test]
fn a_merge_goes_up_to_a_key_within_the_last_field() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::new(vec![1], Some(vec![9])));
    let until = |of: &State, which: std::ops::Range<usize>, at: &[u8]| {
        let bounds = of.fields.merging(which).until(at.to_vec()).bounds();
        bounds.end().map(<[u8]>::to_vec)
    };
    for which in [0..0, 0..1] {
        // Not at the first key they are of, before it, or at their end.
        for beside in [[0], [1], [9], [10]] {
            assert_eq!(until(&state, which.clone(), &beside), Some(vec![9]));
        }
        for within in [[2], [8]] {
            assert_eq!(until(&state, which.clone(), &within), Some(within.to_vec()));
        }
        state.write([(vec![3], Some(vec![7]))].into());
        let _merged = state.merge(0..0, BTreeMap::new());
    }
    let whole = state.fields.merging(0..1).until(vec![9]);
    let _merged = state.merge_all(whole, BTreeMap::new());
    assert_eq!(state.fields.ids().count(), 1, "it leaves nothing");
}

/// Fields move to another directory also once their files have no name in
/// their own.
#[test]
fn fields_move_without_the_names_of_their_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..100, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    for is_named in [true, false] {
        if !is_named {
            let ids: Vec<FieldId> = state.fields.ids().collect();
            let mut left = state.fields.clone();
            left.clear();
            left.remove(&ids).unwrap();
        }
        let other = tempfile::tempdir().unwrap();
        let moved = state.fields.moved(other.path()).unwrap();
        assert_eq!(held(&moved), state.model, "named: {is_named}");
    }
}

/// The name of what is left of a field says which of its plots show: they
/// are among those it has.
#[test]
fn a_name_that_shows_plots_a_field_lacks_opens_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    state.write(some(0..25_000, 1));
    let _merged = state.merge(0..0, BTreeMap::new());
    let (at, _) = state.model.iter().nth(100).unwrap();
    let (_right, _freed) = state.fields.split_off(at).unwrap();
    let name = state.fields.names().last().unwrap();
    let mut whole = Vec::new();
    name.encode(&mut whole).unwrap();
    let plots = whole.split_off(whole.len().checked_sub(8).unwrap());
    let showing = |start: u32, end: u32| {
        let shown = [start.to_le_bytes(), end.to_le_bytes()].concat();
        let bytes = [whole.as_slice(), &shown].concat();
        let names = [StripName::decode(&mut Reader::new(&bytes)).unwrap()];
        Fields::open(dir.path(), Bounds::ALL, &names, Naming::WHOLE)
    };
    let [start, end] = [plots.get(..4), plots.get(4..)]
        .map(|plot| u32::from_le_bytes(plot.unwrap().try_into().unwrap()));
    assert!(showing(start, end).is_ok());
    let lacks = |opened: Result<Fields, FieldError>| matches!(opened, Err(FieldError::Order));
    assert!(lacks(showing(1, 0)), "it ends before it starts");
    assert!(lacks(showing(0, 1 << 20)), "there are fewer");
}

/// A damaged content that lies apart from its page is given by none who
/// reads it, whether alone or with those beside it.
#[test]
fn a_damaged_long_content_is_not_given() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path(), Bounds::ALL);
    // None of them packs.
    let content = |key: u8| {
        let digests = (0..19).map(|at| *Digest::of(&[key, at]).as_bytes());
        digests.collect::<Vec<_>>().concat()
    };
    let long = |key: u8| (vec![key], Some(content(key)));
    state.write((0..5).map(long).collect());
    let _merged = state.merge(0..0, BTreeMap::new());
    assert_eq!(held(&state.fields), state.model);
    let path = std::fs::read_dir(dir.path()).unwrap().next().unwrap();
    let path = path.unwrap().path();
    let mut bytes = std::fs::read(&path).unwrap();
    let third = content(3);
    let at = bytes.windows(third.len()).position(|run| run == third);
    bytes[at.unwrap() + 599] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let spoilt = || oleaph_wal::loss::is_spoilt(dir.path()).unwrap();
    assert!(!spoilt(), "nobody read it");
    let leaves: Vec<_> = state.fields.leaves(Bound::Unbounded).collect();
    assert!(
        matches!(leaves[..], [Err(FieldError::Damaged { .. })]),
        "{leaves:?}"
    );
    assert!(spoilt(), "who opens it next is told");
    assert!(state.fields.get(&[3]).is_err());
    assert_eq!(state.fields.get(&[2]).unwrap(), Some(content(2)));
    assert_eq!(
        state.fields.digests(Bound::Unbounded).count(),
        5,
        "their names"
    );
}

/// Splitting fields writes nothing: both sides hold all they are of, but for
/// a plot across the key, and both are of every key.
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
    let (right, freed) = state.fields.split_off(&at).unwrap();
    let mut right = right.moved(right_dir.path()).unwrap();
    assert!(freed.len() < 100, "the leaves of a page at most");
    let right_model = state.model.split_off(&at);
    let mut right_model = right_model;
    for (key, _) in &freed {
        let _held = state.model.remove(key).or_else(|| right_model.remove(key));
    }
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
    let left: Vec<FieldId> = state.fields.ids().collect();
    assert_eq!(left, ids[..2], "nothing is written");
    let linked: Vec<FieldId> = right.ids().collect();
    assert_eq!(linked, ids[1..], "linked as they were");
    for (its, fields) in [(&dir, &state.fields), (&right_dir, &right)] {
        let names: Vec<StripName> = fields.names().collect();
        let opened = Fields::open(its.path(), Bounds::ALL, &names, Naming::WHOLE).unwrap();
        assert_eq!(held(&opened), held(fields), "opened again");
    }
    // What it writes next is numbered apart from those linked.
    let merged = right.merging(0..1).write([]).unwrap();
    right.install(&merged).unwrap();
    assert_eq!(held(&right), right_model, "merged");

    right.clear();
    assert_eq!(held(&right), Model::new(), "cleared");
    let (empty, none) = right.split_off(&at).unwrap();
    assert_eq!(empty.ids().count(), 0, "there was nothing to split");
    assert_eq!(none, [], "nor to free");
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
