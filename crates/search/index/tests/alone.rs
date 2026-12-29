//! Searches of the keys of a span alone: what they find must be what an
//! index of those documents alone finds, whoever's the others are.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::error::Error;
use std::fs;
use std::ops::RangeInclusive;
use std::sync::Arc;

use oleaph_index::{Embedded, Encoder, Index, IndexError};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::{End, Searched, Seek, Span, Version};
use proptest::prelude::*;

/// The tiny random model `oleaph-infer`'s tests use.
const TINY: &[u8] = include_bytes!("../../infer/tests/tiny.glevemb1");

/// Words close to one another, to be completed and corrected to.
const WORDS: [&str; 8] = [
    "harbour", "harbours", "harbor", "ship", "shipping", "nerve", "緑茶", "緑色",
];

/// A document of one of the owners that share an index: the owner, and its
/// words.
type Owned = (u8, Vec<&'static str>);

/// Each passage found: its key, its place in the document and its score.
type Answer = Vec<(Vec<u8>, u16, u32)>;

/// What is done to the index after a batch.
#[derive(Debug, Clone, Copy)]
enum Chore {
    Nothing,
    Embed,
    Tidy,
}

fn tiny() -> Result<Encoder, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("tiny.glevemb1");
    fs::write(&path, TINY)?;
    let model = ModelFile::new(path, Digest::of(TINY));
    Ok(Encoder::Embedded(Arc::new(Embedder::open(&model)?)))
}

/// The keys of `owner`.
fn owned(owner: u8) -> Span {
    Span::new([owner], End::past_prefix(&[owner])).unwrap()
}

fn embed(index: &Index) -> Result<(), IndexError> {
    while index.embed()? == Embedded::Some {}
    Ok(())
}

/// An index of what `batches` hold of `owners`, embedded to the end.
fn index(
    encoder: Encoder,
    batches: &[(Vec<Owned>, Chore)],
    owners: RangeInclusive<u8>,
) -> Result<Index, IndexError> {
    let index = Index::new(encoder);
    let mut places = 0_u16..;
    for (at, (batch, chore)) in (1..).zip(batches) {
        let mut changes = Vec::new();
        for ((owner, words), place) in batch.iter().zip(&mut places) {
            if owners.contains(owner) {
                let key = [&[*owner][..], &place.to_be_bytes()].concat();
                changes.push((key, Some(words.join(" ").into_bytes())));
            }
        }
        let _applied = index.apply(Version::new(at), changes)?;
        match chore {
            Chore::Nothing => {}
            Chore::Embed => embed(&index)?,
            Chore::Tidy => index.tidy()?,
        }
    }
    embed(&index)?;
    Ok(index)
}

fn alone(index: &Index, owner: u8, query: &str, k: usize) -> Result<Answer, IndexError> {
    let hits = index.search_alone(query, &owned(owner), k)?;
    let told = hits
        .iter()
        .map(|hit| (hit.key().to_vec(), hit.passage(), hit.score()));
    Ok(told.collect())
}

fn batches() -> impl Strategy<Value = Vec<(Vec<Owned>, Chore)>> {
    let words = prop::collection::vec(prop::sample::select(&WORDS[..]), 1..12);
    let chore = prop_oneof![Just(Chore::Nothing), Just(Chore::Embed), Just(Chore::Tidy)];
    let batch = prop::collection::vec((0..3_u8, words), 0..30);
    prop::collection::vec((batch, chore), 1..6)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn what_others_own_changes_nothing(
        batches in batches(),
        query in prop::sample::select(vec![
            "harbour ", "harb", "harbuor ship ", "nerve shipping", "緑", "緑茶 ship", "nothing",
        ]),
        k in 1..20_usize,
        embeds in any::<bool>(),
    ) {
        let encoder = || if embeds { tiny().unwrap() } else { Encoder::Lexical };
        let shared = index(encoder(), &batches, 0..=2).unwrap();
        for owner in 0..3 {
            let own = index(encoder(), &batches, owner..=owner).unwrap();
            let expected = own.search(query, k).unwrap();
            let expected: Answer = expected
                .iter()
                .map(|hit| (hit.key().to_vec(), hit.passage(), hit.score()))
                .collect();
            prop_assert_eq!(alone(&shared, owner, query, k).unwrap(), expected, "{}", owner);
        }
        prop_assert_eq!(alone(&shared, 3, query, k).unwrap(), Answer::new(), "owns nothing");
    }
}

#[test]
fn what_was_deleted_in_the_span_is_not_found() {
    for encoder in [Encoder::Lexical, tiny().unwrap()] {
        let index = Index::new(encoder);
        let ship = || Some(b"the ship".to_vec());
        let written = [([1, 1], ship()), ([1, 2], ship()), ([2, 1], ship())];
        let written = written.map(|(key, value)| (key.to_vec(), value));
        let _applied = index.apply(Version::new(1), written).unwrap();
        embed(&index).unwrap();
        let _deleted = index
            .apply(Version::new(2), [(vec![1, 1], None::<Vec<u8>>)])
            .unwrap();
        let found = alone(&index, 1, "ship ", 9).unwrap();
        let keys: Vec<&[u8]> = found.iter().map(|(key, ..)| key.as_slice()).collect();
        assert_eq!(keys, [[1, 2]]);
    }
}

#[test]
fn a_call_searches_the_index_of_its_node() {
    let index = Arc::new(Index::new(Encoder::Lexical));
    let written = [vec![1, 1], vec![2, 1]].map(|key| (key, Some(b"the ship".to_vec())));
    let _applied = index.apply(Version::new(1), written).unwrap();
    let seek = Seek::new("ship ", owned(1), 9);
    let found = Searched::from(index).seek(&seek).unwrap();
    let told: Vec<_> = found.iter().map(|hit| (hit.key(), hit.text())).collect();
    assert_eq!(told, [(&[1, 1][..], "the ship")]);
}
