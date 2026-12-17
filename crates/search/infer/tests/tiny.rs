//! The embedder with a tiny random model (`tests/tiny/make.py`): what it
//! does with any model, checked without the real one.
#![expect(
    clippy::float_arithmetic,
    reason = "the checks compare scores and dot products"
)]

use std::error::Error;
use std::fs;

use oleaph_infer::{Digest, Embedder, Embedding, LateVectors, LoadError, ModelFile};

/// The image `tests/tiny/make.py` and glev's exporter wrote.
const IMAGE: &[u8] = include_bytes!("tiny.glevemb1");

/// The same model without its late-interaction head.
const PLAIN: &[u8] = include_bytes!("plain.glevemb1");

/// Words of `tests/tiny/make.py`'s vocabulary.
const SHIP: &str = "the ship opened the harbour";
const NERVE: &str = "which nerve signal is in the brain";

/// The tiny model, read from a file as a node reads it.
fn model() -> Result<Embedder, Box<dyn Error>> {
    open(IMAGE)
}

/// The model `image` holds, read from a file as a node reads it.
fn open(image: &[u8]) -> Result<Embedder, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("model.glevemb1");
    fs::write(&path, image)?;
    Ok(Embedder::open(&ModelFile::new(path, Digest::of(image)))?)
}

fn dot(a: &Embedding, b: &Embedding) -> f32 {
    a.as_slice()
        .iter()
        .zip(b.as_slice())
        .map(|(x, y)| x * y)
        .sum()
}

#[test]
fn the_model_has_the_shape_its_image_gives() {
    let model = model().unwrap();
    assert_eq!(model.dims(), 16, "hidden size of the tiny model");
    let debug = format!("{model:?}");
    assert!(debug.contains("dims: 16"), "{debug}");
    assert!(debug.contains("late: Some(8)"), "{debug}");
    assert!(
        model.reranks(),
        "the tiny model has a late-interaction head"
    );
}

#[test]
fn a_model_without_a_late_interaction_head_embeds_but_does_not_rerank() {
    let plain = open(PLAIN).unwrap();
    assert!(!plain.reranks(), "no head");
    assert_eq!(
        plain.embed(SHIP).unwrap(),
        model().unwrap().embed(SHIP).unwrap(),
        "the same embedding as with the head"
    );
    assert!(plain.query(SHIP).is_err(), "no late-interaction vectors");
    assert!(plain.passage(SHIP).is_err(), "nor for a passage");
}

#[test]
fn embeddings_are_unit_vectors_of_their_text() {
    let model = model().unwrap();
    let ship = model.embed(SHIP).unwrap();
    let nerve = model.embed(NERVE).unwrap();
    assert_eq!(ship.as_slice().len(), 16, "one component per dimension");
    assert!((dot(&ship, &ship) - 1.0).abs() < 1e-4, "unit length");
    assert!(dot(&ship, &nerve) < 0.999, "other text, other vector");
    assert_eq!(
        model.embed(SHIP).unwrap(),
        ship,
        "the same text, the same vector"
    );
    assert_eq!(
        model.query(SHIP).unwrap().embedding(),
        &ship,
        "a query's embedding"
    );
    assert_eq!(
        model.passage(SHIP).unwrap().0,
        ship,
        "a passage's embedding"
    );
}

#[test]
fn a_passage_keeps_at_most_the_cap_of_vectors() {
    let model = model().unwrap();
    // One count word, two words of centroid ids for the cap of 4, and one
    // code word for each of 4 vectors of 8 dimensions at two bits.
    let words = |text: &str| model.passage(text).unwrap().1.words().to_vec();
    let short = words("sea");
    assert_eq!(short.len(), 7, "the fixed size of a stored passage");
    assert_eq!(short.first(), Some(&3), "bos, the word and eos");
    assert_eq!(
        words(SHIP).first(),
        Some(&4),
        "seven tokens reduced to the cap"
    );
}

#[test]
fn reranking_prefers_the_passage_the_query_repeats() {
    let model = model().unwrap();
    let query = model.query(SHIP).unwrap();
    let (_, own) = model.passage(SHIP).unwrap();
    let (_, other) = model.passage(NERVE).unwrap();
    let own_score = model.rerank(&query, &own).unwrap();
    let other_score = model.rerank(&query, &other).unwrap();
    assert!(own_score > other_score, "{own_score} against {other_score}");
    assert!(
        own_score > 2.0,
        "seven query vectors each find a near copy: {own_score}"
    );
    let stored = LateVectors::from_words(own.words().to_vec());
    assert_eq!(
        model.rerank(&query, &stored).ok(),
        Some(own_score),
        "read back"
    );
}

#[test]
fn stored_vectors_of_another_shape_are_refused() {
    let model = model().unwrap();
    let query = model.query(SHIP).unwrap();
    for words in [vec![], vec![0; 8], vec![5, 0, 0, 0, 0, 0, 0]] {
        assert!(
            model
                .rerank(&query, &LateVectors::from_words(words.clone()))
                .is_err(),
            "{words:?}"
        );
    }
}

#[test]
fn an_image_cut_short_or_with_bytes_past_its_end_is_malformed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("image");
    let mut longer = IMAGE.to_vec();
    longer.push(0);
    let shorter = &IMAGE[..IMAGE.len() - 1];
    let header = &IMAGE[..24];
    for bytes in [&longer[..], shorter, header] {
        fs::write(&path, bytes).unwrap();
        let file = ModelFile::new(&path, Digest::of(bytes));
        assert!(
            matches!(Embedder::open(&file), Err(LoadError::Malformed(_))),
            "{} bytes",
            bytes.len()
        );
    }
}

#[test]
fn one_model_serves_every_thread() {
    fn shared<T: Send + Sync>(_: &T) {}
    shared(&model().unwrap());
}
