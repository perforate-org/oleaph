//! The embedder against the real model.
//!
//! The tests marked `ignore` need the `bekko-embedding-v1-a8m` image, as
//! glev's `export_embedding_pack --late` writes it:
//!
//! ```text
//! OLEAPH_INFER_EMBEDDER=bekko-a8m.glevemb1 \
//! OLEAPH_INFER_EMBEDDER_SHA256=<sha256 of the file> \
//!     cargo test -p oleaph-infer -- --ignored
//! ```
//!
//! The texts are the parity pairs of glev's `late-v1/fixture.json`, with
//! the `MaxSim` scores `PyTorch` gave on the float model.
#![expect(
    clippy::float_arithmetic,
    reason = "the checks compare scores and dot products"
)]

use std::env;
use std::error::Error;
use std::fs;

use oleaph_infer::{Digest, Embedder, Embedding, LoadError, ModelFile};

/// A query, the passage judged relevant to it, and `PyTorch`'s `MaxSim` of
/// the two after the passage's vectors were capped and quantized.
struct Pair {
    query: &'static str,
    passage: &'static str,
    maxsim: f32,
}

const PAIRS: [Pair; 3] = [
    Pair {
        query: "神戸港が開港したのはいつ",
        passage: "(神戸港) 「神戸」は当時、開港場一帯の村の名前でしかなかったが、公文書には、開港直後の1868年（慶応4年、明治元年）には「神戸港」の名称がすでに現れている。やがて外国人の手によって居留地ができ始め、西洋文化の入り口として発展して「神戸」の名が著名になっていった。1872年（明治5年）、和田岬に和田岬灯台が設置されて1892年（明治25年）に勅令により、旧生田川（現フラワーロード）河口から和田岬までの全体が「神戸港」となる。",
        maxsim: 6.583_124,
    },
    Pair {
        query: "Quel est le travail du système nerveux périphérique?",
        passage: "(Système nerveux périphérique) Le système nerveux périphérique (SNP) est la partie du système nerveux formée des ganglions et des nerfs à l'extérieur du cerveau et de la moelle épinière. Sa fonction principale est de faire circuler l'information entre les organes et le système nerveux central (SNC). À l'inverse du SNC, le SNP n'est pas protégé par les os du crane et de la colonne ; il n'est pas non plus recouvert par la barrière hémato-encéphalique qui assure l'isolation du SNC. Ce manque de défense laisse le SNP beaucoup plus exposé aux lésions mécaniques et aux toxines.",
        maxsim: 8.795_26,
    },
    Pair {
        query: "What organization proposed listing PFOA under the Stockholm Convention?",
        passage: "Legal actions\nInternational action: Stockholm Convention\nPFOA was proposed for listing under the Stockholm Convention on Persistent Organic Pollutants in 2015, and on May 10, 2019, PFOA, its salts, and PFOA-related compounds were added to Annex A of the Stockholm Convention by the Conference of the Parties. A few specific exemptions remained. Among them is a time-bound exemption for PFOA in fire-fighting foam.",
        maxsim: 10.567_966,
    },
];

/// The model the environment names.
fn model() -> Result<Embedder, Box<dyn Error>> {
    let path = env::var("OLEAPH_INFER_EMBEDDER")?;
    let digest: Digest = env::var("OLEAPH_INFER_EMBEDDER_SHA256")?.parse()?;
    Ok(Embedder::open(&ModelFile::new(path, digest))?)
}

fn dot(a: &Embedding, b: &Embedding) -> f32 {
    a.as_slice()
        .iter()
        .zip(b.as_slice())
        .map(|(x, y)| x * y)
        .sum()
}

#[test]
#[ignore = "needs the bekko-embedding-v1-a8m image (OLEAPH_INFER_EMBEDDER)"]
fn embeddings_are_unit_vectors_that_find_their_passage() {
    let model = model().unwrap();
    assert_eq!(model.dims(), 384, "bekko-embedding-v1 has 384 dimensions");
    let passages: Vec<Embedding> = PAIRS
        .iter()
        .map(|pair| model.embed(pair.passage).unwrap())
        .collect();
    for (own, pair) in PAIRS.iter().enumerate() {
        let query = model.embed(pair.query).unwrap();
        assert!((dot(&query, &query) - 1.0).abs() < 1e-3, "unit length");
        let best = (0..passages.len())
            .max_by(|&a, &b| dot(&query, &passages[a]).total_cmp(&dot(&query, &passages[b])))
            .unwrap();
        assert_eq!(best, own, "{:?} finds its own passage", pair.query);
    }
}

#[test]
#[ignore = "needs the bekko-embedding-v1-a8m image (OLEAPH_INFER_EMBEDDER)"]
fn reranking_matches_the_float_model_and_ranks_the_relevant_passage_first() {
    let model = model().unwrap();
    let stored: Vec<_> = PAIRS
        .iter()
        .map(|pair| model.passage(pair.passage).unwrap().1)
        .collect();
    for (own, pair) in PAIRS.iter().enumerate() {
        let query = model.query(pair.query).unwrap();
        assert_eq!(
            query.embedding(),
            &model.embed(pair.query).unwrap(),
            "a query's embedding is its plain embedding"
        );
        let scores: Vec<f32> = stored
            .iter()
            .map(|passage| model.rerank(&query, passage).unwrap())
            .collect();
        let score = scores[own];
        // The INT8 weights move each token vector a little from the float
        // model's; the sum over the query's tokens stays within 3 %.
        assert!(
            (score - pair.maxsim).abs() < 0.03 * pair.maxsim,
            "{:?}: {score} against PyTorch's {}",
            pair.query,
            pair.maxsim
        );
        assert!(
            scores.iter().all(|&other| other <= score),
            "{:?} ranks its own passage first: {scores:?}",
            pair.query
        );
    }
}

#[test]
fn an_image_with_the_right_digest_but_no_model_is_malformed() {
    let dir = tempfile::tempdir().unwrap();
    for bytes in [&b"GLEV"[..], &b"GLEVEMB1 but then no proper header"[..]] {
        let path = dir.path().join("image");
        fs::write(&path, bytes).unwrap();
        let file = ModelFile::new(&path, Digest::of(bytes));
        assert!(
            matches!(Embedder::open(&file), Err(LoadError::Malformed(_))),
            "{bytes:?} is not an image"
        );
    }
}
