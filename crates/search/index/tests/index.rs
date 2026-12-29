//! The index against a model of what it should find, with and without
//! embeddings.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::sync::Arc;

use oleaph_index::{Applied, Embedded, Encoder, Index, IndexError};
use oleaph_infer::{Digest, Embedder, ModelFile};
use oleaph_storage::Version;
use proptest::prelude::*;

/// The tiny random model `oleaph-infer`'s tests use.
const TINY: &[u8] = include_bytes!("../../infer/tests/tiny.glevemb1");

fn tiny() -> Result<Encoder, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("tiny.glevemb1");
    fs::write(&path, TINY)?;
    Ok(Encoder::Embedded(Arc::new(Embedder::open(
        &ModelFile::new(path, Digest::of(TINY)),
    )?)))
}

fn put(key: &str, value: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (key.as_bytes().to_vec(), Some(value.as_bytes().to_vec()))
}

fn delete(key: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (key.as_bytes().to_vec(), None)
}

/// Embeds every passage `index` has left to embed.
fn embed(index: &Index) -> Result<(), IndexError> {
    while index.embed()? == Embedded::Some {}
    Ok(())
}

/// The keys of the documents `query` finds, best first.
fn found(index: &Index, query: &str) -> Result<Vec<String>, IndexError> {
    Ok(index
        .search(query, 10)?
        .iter()
        .map(|hit| String::from_utf8_lossy(hit.key()).into_owned())
        .collect())
}

//= docs/search.md#search
//# A space can index the text of its values and answer searches by words, in
//# Japanese and English, and by meaning.
#[test]
fn a_document_is_found_by_its_words_until_it_changes() {
    let index = Index::new(Encoder::Lexical);
    assert!(index.is_empty(), "a new index holds nothing");
    let applied = index
        .apply(
            Version::new(1),
            [
                put(
                    "tea",
                    r#"{"title": "緑茶の淹れ方", "body": "Steep green tea for two minutes."}"#,
                ),
                put("ship", "The ship left the harbour."),
            ],
        )
        .unwrap();
    assert_eq!(applied, Applied::Indexed);
    assert_eq!(index.watermark(), Version::new(1));
    assert_eq!(index.len(), 2, "one passage each");
    assert_eq!(found(&index, "緑茶").unwrap(), ["tea"]);
    assert_eq!(found(&index, "harbour ship").unwrap(), ["ship"]);

    assert_eq!(
        index
            .apply(
                Version::new(2),
                [put("tea", "Black tea wants boiling water.")],
            )
            .unwrap(),
        Applied::Indexed
    );
    assert_eq!(found(&index, "緑茶").unwrap(), Vec::<String>::new());
    assert_eq!(found(&index, "boiling").unwrap(), ["tea"]);

    assert_eq!(
        index.apply(Version::new(3), [delete("ship")]).unwrap(),
        Applied::Indexed
    );
    assert_eq!(found(&index, "harbour").unwrap(), Vec::<String>::new());
    assert_eq!(index.len(), 1);
    assert!(!index.is_empty(), "a passage of tea is left");

    assert_eq!(
        index.apply(Version::new(4), [delete("tea")]).unwrap(),
        Applied::Indexed
    );
    assert!(index.is_empty(), "nothing is left");
}

#[test]
fn a_batch_at_or_below_the_watermark_changes_nothing() {
    let index = Index::new(Encoder::Lexical);
    assert_eq!(
        index.apply(Version::new(5), [put("a", "apple")]).unwrap(),
        Applied::Indexed
    );
    assert_eq!(
        index.apply(Version::new(5), [delete("a")]).unwrap(),
        Applied::Already
    );
    assert_eq!(
        index.apply(Version::new(4), [delete("a")]).unwrap(),
        Applied::Already
    );
    assert_eq!(found(&index, "apple").unwrap(), ["a"]);
    assert_eq!(index.watermark(), Version::new(5));
}

#[test]
fn a_hit_names_its_passage() {
    let index = Index::new(Encoder::Lexical);
    let long = format!(
        "{}\n{}",
        "filler words here. ".repeat(20),
        "The answer is purple."
    );
    assert_eq!(
        index.apply(Version::new(1), [put("doc", &long)]).unwrap(),
        Applied::Indexed
    );
    let hits = index.search("purple", 1).unwrap();
    let hit = hits.first().unwrap();
    assert_eq!((hit.key(), hit.passage()), (b"doc".as_slice(), 1));
    assert!(hit.text().contains("purple"), "{}", hit.text());
    let first = index.search("filler", 1).unwrap();
    assert_eq!(first.first().map(oleaph_index::Hit::passage), Some(0));
}

#[test]
fn a_document_ranks_by_all_its_text_and_is_found_once() {
    let index = Index::new(Encoder::Lexical);
    let filler = "filler words here. ".repeat(20);
    let both = format!("A green one.\n{filler}\nA tall green teapot.\n{filler}\nThe spout.");
    let documents = [
        put("both", &both),
        put("green", &format!("A green thing.\n{filler}\n{filler}")),
        put("spout", &format!("A spout.\n{filler}\n{filler}")),
    ];
    let _indexed = index.apply(Version::new(1), documents).unwrap();
    let hits = index.search("green spout ", 10).unwrap();
    let first = hits.first().unwrap();
    assert_eq!(first.key(), b"both", "no passage of it has both words");
    assert_eq!(hits.len(), 3, "each once");
    let teapot = index.search("green teapot ", 1).unwrap();
    let teapot = teapot.first().unwrap();
    assert!(teapot.text().contains("teapot"), "{}", teapot.text());
}

#[test]
fn a_word_in_a_title_tells_more() {
    let index = Index::new(Encoder::Lexical);
    let documents = [
        put("body", r#"{"title": "Kettle", "body": "For your tea"}"#),
        put("title", r#"{"title": "Tea", "body": "For your kettle"}"#),
        put("other", r#"{"label": "Tea", "body": "For your kettle"}"#),
    ];
    let _indexed = index.apply(Version::new(1), documents).unwrap();
    let first = |query: &str| found(&index, query).unwrap().first().cloned();
    assert_eq!(first("tea ").as_deref(), Some("title"));
    assert_eq!(first("kettle ").as_deref(), Some("body"));
    index.tidy().unwrap();
    assert_eq!(first("tea ").as_deref(), Some("title"));
}

#[test]
fn a_word_finds_its_other_forms_and_what_it_was_mistyped_for() {
    let index = Index::new(Encoder::Lexical);
    let documents = [put("run", "Running shoes"), put("tea", "Café teapots")];
    let _indexed = index.apply(Version::new(1), documents).unwrap();
    for (query, key) in [
        ("shoe ", "run"),
        ("runs ", "run"),
        ("runing shoe ", "run"),
        ("cafe ", "tea"),
        ("teap", "tea"),
    ] {
        assert_eq!(found(&index, query).unwrap(), [key], "{query}");
    }
}

#[test]
fn embeddings_find_what_words_find_and_follow_changes() {
    let index = Index::new(tiny().unwrap());
    assert_eq!(
        index
            .apply(
                Version::new(1),
                [
                    put("ship", "the ship opened the harbour"),
                    put("nerve", "which nerve signal is in the brain"),
                ],
            )
            .unwrap(),
        Applied::Indexed
    );
    assert_eq!(found(&index, "harbour").unwrap(), ["ship"], "words at once");
    embed(&index).unwrap();
    assert_eq!(found(&index, "harbour").unwrap().len(), 2, "then the rest");
    let hits = index.search("the ship opened the harbour", 2).unwrap();
    assert_eq!(
        hits.first().map(oleaph_index::Hit::key),
        Some(b"ship".as_slice())
    );
    assert_eq!(
        index.apply(Version::new(2), [delete("ship")]).unwrap(),
        Applied::Indexed
    );
    assert_eq!(
        found(&index, "the ship opened the harbour").unwrap(),
        ["nerve"],
        "the embedding still ranks what is left"
    );
}

//= docs/search.md#search
//# A space can index the text of its values and answer searches by words, in
//# Japanese and English, and by meaning.
#[test]
fn embeddings_find_passages_that_share_no_word_with_the_query() {
    let index = Index::new(tiny().unwrap());
    assert_eq!(
        index
            .apply(
                Version::new(1),
                [
                    put("ship", "the ship opened the harbour"),
                    put("nerve", "which nerve signal is in the brain")
                ]
            )
            .unwrap(),
        Applied::Indexed
    );
    embed(&index).unwrap();
    let mut keys = found(&index, "opened signal").unwrap();
    keys.sort();
    assert_eq!(keys, ["nerve", "ship"], "words find each through one word");
    assert_eq!(
        found(&index, "harbour").unwrap().len(),
        2,
        "the embedding ranks the other too"
    );
    let lexical = Index::new(Encoder::Lexical);
    assert_eq!(
        lexical
            .apply(
                Version::new(1),
                [
                    put("ship", "the ship opened the harbour"),
                    put("nerve", "which nerve signal is in the brain")
                ]
            )
            .unwrap(),
        Applied::Indexed
    );
    assert_eq!(
        found(&lexical, "harbour").unwrap(),
        ["ship"],
        "words alone find one"
    );
}

#[test]
fn nothing_is_found_in_nothing_or_by_nothing() {
    let index = Index::new(Encoder::Lexical);
    assert_eq!(found(&index, "apple").unwrap(), Vec::<String>::new());
    assert_eq!(
        index.apply(Version::new(1), [put("a", "apple")]).unwrap(),
        Applied::Indexed
    );
    assert_eq!(found(&index, "!?").unwrap(), Vec::<String>::new());
}

#[test]
fn scores_fall_with_rank() {
    let index = Index::new(Encoder::Lexical);
    assert_eq!(
        index
            .apply(
                Version::new(1),
                [
                    put("a", "apple apple apple"),
                    put("b", "apple and other words")
                ]
            )
            .unwrap(),
        Applied::Indexed
    );
    let scores: Vec<u32> = index
        .search("apple", 2)
        .unwrap()
        .iter()
        .map(oleaph_index::Hit::score)
        .collect();
    // BM25 beside the best of it, which scores 2^24.
    let [best, next] = *scores else {
        panic!("both have the word: {scores:?}");
    };
    assert_eq!(best, 1 << 24);
    assert!((1..best).contains(&next), "{next}");
}

#[test]
fn searches_batches_and_merges_go_on_together() {
    let index = Index::new(Encoder::Lexical);
    let last = 200_u64;
    let batch = |at: u64| {
        // Both documents say the same version, so a search that sees half a
        // batch sees two versions.
        ["left", "right"].map(|key| put(key, &format!("both v{at}")))
    };
    assert_eq!(
        index.apply(Version::new(1), batch(1)).unwrap(),
        Applied::Indexed
    );
    std::thread::scope(|scope| {
        let writing = scope.spawn(|| {
            for at in 2..=last {
                assert_eq!(
                    index.apply(Version::new(at), batch(at)).unwrap(),
                    Applied::Indexed
                );
            }
        });
        let tidying = scope.spawn(|| {
            while index.watermark() < Version::new(last) {
                index.tidy().unwrap();
            }
        });
        while !writing.is_finished() {
            let texts: Vec<String> = index
                .search("both", 10)
                .unwrap()
                .iter()
                .map(|hit| hit.text().to_owned())
                .collect();
            assert_eq!(texts.len(), 2, "each document once: {texts:?}");
            assert_eq!(texts.first(), texts.last(), "of one version");
        }
        writing.join().unwrap();
        tidying.join().unwrap();
    });
    index.tidy().unwrap();
    assert_eq!(index.len(), 2);
    assert_eq!(found(&index, &format!("v{last}")).unwrap().len(), 2);
}

#[test]
fn settling_takes_any_number_of_documents() {
    let index = Index::new(Encoder::Lexical);
    let documents = |count: u32| {
        (0..count).map(|n| (n.to_be_bytes().to_vec(), format!("same w{n}").into_bytes()))
    };
    index.settle(Version::new(1), documents(2500)).unwrap();
    assert_eq!(index.len(), 2500);
    index.settle(Version::new(2), documents(1200)).unwrap();
    assert_eq!(index.len(), 1200, "the rest are gone");
    assert!(index.search("w1200", 1).unwrap().is_empty(), "of those");
    assert_eq!(index.search("w1199", 1).unwrap().len(), 1);
    index.settle::<Vec<u8>>(Version::new(3), []).unwrap();
    assert!(index.is_empty(), "nothing is left");
}

/// A change to one of a few documents, each a few words of a small
/// vocabulary.
fn change() -> impl Strategy<Value = (u8, Option<Vec<u8>>)> {
    let words = prop::collection::vec(0..6_u8, 0..4);
    (0..5_u8, prop::option::of(words))
}

const WORDS: [&str; 6] = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After any batches, some of them settled rather than applied and some
    /// tidied after, a word finds exactly the documents that hold it now.
    #[test]
    fn a_word_finds_exactly_the_documents_holding_it(batches in prop::collection::vec((prop::collection::vec(change(), 1..4), any::<bool>(), any::<bool>()), 1..24)) {
        let index = Index::new(Encoder::Lexical);
        let mut model: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (at, (batch, settled, tidied)) in (1..).zip(batches) {
            let changes: Vec<(Vec<u8>, Option<Vec<u8>>)> = batch
                .into_iter()
                .map(|(doc, words)| {
                    let key = format!("doc{doc}");
                    if let Some(words) = words {
                        let _was = model.insert(key.clone(), words.clone());
                        let text: Vec<&str> = words.iter().filter_map(|&w| WORDS.get(usize::from(w)).copied()).collect();
                        (key.into_bytes(), Some(text.join(" ").into_bytes()))
                    } else {
                        let _was = model.remove(&key);
                        (key.into_bytes(), None)
                    }
                })
                .collect();
            // A key changed twice in a batch takes its last value; so does the model.
            if settled {
                let documents = model.iter().map(|(key, words)| {
                    let text: Vec<&str> = words.iter().filter_map(|&w| WORDS.get(usize::from(w)).copied()).collect();
                    (key.clone().into_bytes(), text.join(" ").into_bytes())
                });
                index.settle(Version::new(at), documents).unwrap();
            } else {
                assert_eq!(index.apply(Version::new(at), changes).unwrap(), Applied::Indexed);
            }
            if tidied {
                index.tidy().unwrap();
            }
        }
        prop_assert_eq!(index.len(), model.values().filter(|words| !words.is_empty()).count());
        for (number, word) in (0..).zip(WORDS) {
            let expected: Vec<String> = model.iter().filter(|(_, words)| words.contains(&number)).map(|(key, _)| key.clone()).collect();
            let mut got = found(&index, word).map_err(|error| TestCaseError::fail(error.to_string()))?;
            got.sort();
            prop_assert_eq!(got, expected, "{}", word);
        }
    }
}

#[test]
fn a_new_document_is_found_by_a_word_of_its_own_before_it_is_embedded() {
    let index = Index::new(tiny().unwrap());
    let old = (0..40).map(|n| {
        put(
            &format!("old{n}"),
            &format!("The ship {n} left the harbour."),
        )
    });
    assert_eq!(index.apply(Version::new(1), old).unwrap(), Applied::Indexed);
    embed(&index).unwrap();
    let new = [put("new", "A zeppelin flew.")];
    assert_eq!(index.apply(Version::new(2), new).unwrap(), Applied::Indexed);
    let first = found(&index, "zeppelin").unwrap().into_iter().next();
    assert_eq!(first.as_deref(), Some("new"));
}
