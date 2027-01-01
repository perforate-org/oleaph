//! Which documents lie nearest a vector.
#![expect(
    clippy::unwrap_used,
    clippy::float_arithmetic,
    reason = "test code: a failure should panic with context, and scores are compared"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_index::{Counting, Document, Embedded, Encoder, Filter, Index, IndexError, Measure};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::Version;
use proptest::prelude::*;

/// The tiny random model `oleaph-infer`'s tests use.
const TINY: &[u8] = include_bytes!("../../infer/tests/tiny.glevemb1");

fn placed(vector: &[f32], owner: i64) -> Document {
    Document::placed(vector, vec![("owner".to_owned(), Value::Int64(owner))])
}

fn owned_by(owner: i64) -> Filter {
    Filter::compare("owner", CmpOp::Eq, &Value::Int64(owner)).unwrap()
}

/// The keys of the `most` documents nearest `vector`.
fn nearest(index: &Index, vector: &[f32], most: usize, counted: Counting<'_>) -> Vec<String> {
    let near = index
        .glimpse()
        .near((vector, Measure::Dot), most, counted)
        .unwrap()
        .into_iter();
    near.map(|(key, _)| String::from_utf8(key).unwrap())
        .collect()
}

#[test]
fn the_nearest_of_those_that_count_come_first() {
    let index = Index::new(Encoder::Given(2));
    let documents = [
        ("east", [1.0, 0.0], 1),
        ("north", [0.0, 1.0], 2),
        ("northeast", [0.5_f32.sqrt(), 0.5_f32.sqrt()], 1),
        ("west", [-1.0, 0.0], 2),
    ];
    let documents = documents
        .map(|(key, vector, owner)| (key.as_bytes().to_vec(), Some(placed(&vector, owner))));
    let _applied = index.apply(Version::new(1), documents).unwrap();
    assert_eq!(index.embed().unwrap(), Embedded::All);

    let east = [1.0, 0.0];
    let all = ["east", "northeast", "north", "west"];
    assert_eq!(nearest(&index, &east, 9, Counting::All), all);
    assert_eq!(nearest(&index, &east, 2, Counting::All), all[..2]);
    assert!(nearest(&index, &east, 0, Counting::All).is_empty());
    let scores = index
        .glimpse()
        .near((&east, Measure::Dot), 9, Counting::All)
        .unwrap();
    for ((_, score), wanted) in scores.iter().zip([1.0, 0.5_f64.sqrt(), 0.0, -1.0]) {
        assert!((score - wanted).abs() < 1e-6, "{scores:?}");
    }

    let (second, first) = (owned_by(2), owned_by(1));
    let some: BTreeSet<&[u8]> = [&b"north"[..], b"northeast", b"south"].into();
    let of = |counted| nearest(&index, &east, 1, counted);
    assert_eq!(of(Counting::Where(&second)), ["north"]);
    assert_eq!(of(Counting::These(&some)), ["northeast"]);
    assert_eq!(of(Counting::Both(&some, &second)), ["north"]);
    assert_eq!(of(Counting::Both(&some, &first)), ["northeast"]);

    let moved = [
        (b"east".to_vec(), None),
        (b"west".to_vec(), Some(placed(&east, 1))),
        (b"north".to_vec(), Some(placed(&[1.0, 0.0, 0.0], 2))),
    ];
    let _moved = index.apply(Version::new(2), moved).unwrap();
    assert_eq!(
        nearest(&index, &east, 9, Counting::All),
        ["west", "northeast"],
        "one went, one moved, and one is too long now"
    );
    let short = index
        .glimpse()
        .near((&[1.0], Measure::Dot), 1, Counting::All)
        .unwrap_err();
    assert!(matches!(short, IndexError::Unlike) && !short.is_damage());
}

#[test]
fn a_document_without_a_vector_is_near_nothing() {
    let index = Index::new(Encoder::Lexical);
    let documents = [
        (b"a".to_vec(), Some(placed(&[1.0], 1))),
        (b"b".to_vec(), Some(Document::told("tea".into(), vec![]))),
    ];
    let _applied = index.apply(Version::new(1), documents).unwrap();
    assert_eq!(index.len(), 1, "the one that has words");
    assert!(nearest(&index, &[1.0], 9, Counting::All).is_empty());
}

#[test]
fn a_saved_index_opens_for_vectors_as_long_alone() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(Encoder::Given(2), dir.path()).unwrap();
    let east = (b"east".to_vec(), Some(placed(&[1.0, 0.0], 1)));
    let _applied = index.apply(Version::new(1), [east]).unwrap();
    index.save().unwrap();
    drop(index);
    let same = Index::open(Encoder::Given(2), dir.path()).unwrap();
    assert_eq!(nearest(&same, &[0.0, 1.0], 1, Counting::All), ["east"]);
    drop(same);
    let other = Index::open(Encoder::Given(3), dir.path()).unwrap();
    assert!(other.is_empty());
}

#[test]
fn a_text_is_found_once_by_the_nearest_of_its_passages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tiny.glevemb1");
    fs::write(&path, TINY).unwrap();
    let model = Embedder::open(&ModelFile::new(path, Digest::of(TINY))).unwrap();
    let model = Arc::new(model);
    let index = Index::new(Encoder::Embedded(Arc::clone(&model)));
    let asked = "the ship opened the harbour";
    // One has more passages than are looked at for the few that are wanted.
    let long = [asked, &"which nerve signal ".repeat(400)].concat();
    let told = |key: &str, text: &str| {
        let document = Document::told(text.to_owned(), Vec::new());
        (key.as_bytes().to_vec(), Some(document))
    };
    let documents = [
        told("long", &format!("{asked}\n").repeat(2_000)),
        told("mixed", &long),
        told("same", asked),
        told("other", "is in the brain"),
    ];
    let _applied = index.apply(Version::new(1), documents).unwrap();
    let vector = model.embed(asked).unwrap().as_slice().to_vec();
    assert!(
        nearest(&index, &vector, 9, Counting::All).is_empty(),
        "not embedded yet"
    );
    while index.embed().unwrap() == Embedded::Some {}
    let found = index
        .glimpse()
        .near((&vector, Measure::Dot), 3, Counting::All)
        .unwrap();
    assert_eq!(found.len(), 3, "{found:?}");
    let keys: BTreeSet<_> = found.iter().map(|(key, _)| key).collect();
    assert_eq!(keys.len(), 3, "each once: {found:?}");
    let (key, score) = &found[0];
    assert_eq!(key, b"same");
    assert!((score - 1.0).abs() < 1e-3, "{score}");
    assert_eq!(nearest(&index, &vector, 9, Counting::All).len(), 4);
}

fn measure() -> impl Strategy<Value = Measure> {
    prop_oneof![Just(Measure::Dot), Just(Measure::Apart)]
}

proptest! {
    /// What is found is what a look at each finds, whatever changed since.
    #[test]
    fn the_nearest_are_those_that_a_look_at_each_finds(
        batches in prop::collection::vec(
            prop::collection::btree_map(
                0..40_u8, prop::option::of((prop::array::uniform4(-1.0..1.0_f32), 0..3_i64)), 1..30,
            ),
            1..4,
        ),
        sought in prop::array::uniform4(-1.0..1.0_f32),
        owner in 0..3_i64,
        most in 1..6_usize,
        measure in measure(),
    ) {
        let index = Index::new(Encoder::Given(4));
        let mut held = BTreeMap::new();
        for (at, batch) in (1..).zip(batches) {
            held.extend(batch.clone());
            let changes = batch.into_iter().map(|(key, value)| {
                (vec![key], value.map(|(vector, whose)| placed(&vector, whose)))
            });
            let _applied = index.apply(Version::new(at), changes).unwrap();
        }
        let near = |vector: [f32; 4]| {
            let each = vector.iter().zip(sought);
            let each = each.map(|(a, b)| (f64::from(*a), f64::from(b)));
            match measure {
                Measure::Dot => each.map(|(a, b)| a * b).sum::<f64>(),
                Measure::Apart => -each.map(|(a, b)| (a - b) * (a - b)).sum::<f64>(),
            }
        };
        let held = held.into_iter().filter_map(|(key, value)| Some((key, value?)));
        let owned = held.filter(|(_, (_, of))| *of == owner);
        let mut wanted: Vec<_> = owned.map(|(_, (vector, _))| near(vector)).collect();
        wanted.sort_by(|a, b| b.total_cmp(a));
        wanted.truncate(most);
        let found = index.glimpse().near((&sought, measure), most, Counting::Where(&owned_by(owner))).unwrap();
        prop_assert_eq!(found.len(), wanted.len());
        for ((_, score), best) in found.iter().zip(&wanted) {
            // The codes pick more than there are.
            prop_assert!((score - best).abs() < 1e-5, "{:?} {:?}", found, wanted);
        }
    }

    /// Of those that lie as near, the same come first wherever each is held.
    #[test]
    fn indexes_of_the_same_vectors_tell_the_same(
        rounds in prop::collection::vec(
            (prop::collection::btree_map(0..40_u8, prop::option::of(prop::array::uniform2(0..3_u8)), 1..20), any::<bool>()),
            1..12,
        ),
        sought in prop::array::uniform2(-1.0..1.0_f32),
        most in 0..6_usize,
        measure in measure(),
    ) {
        let [index, alone] = [(); 2].map(|()| Index::new(Encoder::Given(2)));
        let mut now = BTreeMap::new();
        let mut last = index.glimpse();
        for (at, (round, tidies)) in (1..).zip(rounds) {
            now.extend(round.clone());
            let changes = round.into_iter().map(|(key, vector)| {
                (vec![key], vector.map(|vector| placed(&vector.map(f32::from), 0)))
            });
            let changes: Vec<_> = changes.collect();
            last = index.as_if(changes.clone()).unwrap();
            let _applied = index.apply(Version::new(at), changes).unwrap();
            if tidies {
                index.tidy().unwrap();
            }
        }
        let now = now.into_iter().filter_map(|(key, vector)| {
            Some((vec![key], Some(placed(&vector?.map(f32::from), 0))))
        });
        let _applied = alone.apply(Version::new(1), now).unwrap();
        let wanted = alone.glimpse().near((&sought, measure), most, Counting::All).unwrap();
        for told in [index.glimpse(), last] {
            prop_assert_eq!(&told.near((&sought, measure), most, Counting::All).unwrap(), &wanted);
        }
    }
}
