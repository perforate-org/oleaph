//! Embeddings of passages, made on as many threads as the machine has.

use std::num::NonZero;
use std::sync::Arc;
use std::thread;

use super::error::IndexError;
use oleaph_infer::{EmbedError, Embedder, Embedding, LateVectors, Query};

/// How an index embeds its passages.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Encoder {
    /// Not at all: the index searches words alone.
    Lexical,
    /// Not by itself: each document comes with its vector, of so many numbers
    /// ([`Document::placed`](crate::Document::placed)). One of another length
    /// is left out.
    Given(u16),
    /// With this model: the index also searches by embedding and, when the
    /// model has a late-interaction head, reranks by it.
    Embedded(Arc<Embedder>),
}

/// A passage's embedding, as little-endian `f32`s, and its
/// late-interaction vectors when the model makes them.
#[derive(Debug, Clone)]
pub(super) struct Dense {
    row: Vec<u8>,
    late: Option<LateVectors>,
}

impl Dense {
    fn of(embedding: &Embedding, late: Option<LateVectors>) -> Self {
        Self {
            row: embedding
                .as_slice()
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
            late,
        }
    }

    /// The embedding `row` and the vectors `late`, made before.
    pub(super) const fn new(row: Vec<u8>, late: Option<LateVectors>) -> Self {
        Self { row, late }
    }

    /// The embedding and the late-interaction vectors.
    pub(super) fn into_parts(self) -> (Vec<u8>, Option<LateVectors>) {
        (self.row, self.late)
    }
}

/// A query as an embedded index searches with it.
#[derive(Debug)]
pub(super) enum Probe {
    /// Its embedding, from a model without a late-interaction head.
    Plain(Vec<f32>),
    /// Its embedding and late-interaction vectors.
    Late(Query),
}

impl Probe {
    /// The query's embedding.
    pub(super) fn embedding(&self) -> &[f32] {
        match self {
            Self::Plain(embedding) => embedding,
            Self::Late(query) => query.embedding().as_slice(),
        }
    }
}

impl Encoder {
    /// What tells the vectors it makes from those of another.
    pub(super) fn made(&self) -> Vec<u8> {
        match self {
            Self::Lexical => Vec::new(),
            Self::Given(length) => [&b"given"[..], &length.to_le_bytes()].concat(),
            Self::Embedded(embedder) => embedder.digest().to_bytes().to_vec(),
        }
    }

    /// The digest that names the model, if there is one.
    #[must_use]
    pub fn model(&self) -> Option<[u8; 32]> {
        match self {
            Self::Lexical | Self::Given(_) => None,
            Self::Embedded(embedder) => Some(embedder.digest().to_bytes()),
        }
    }

    /// The embedding of `text`, if there is a model: what [`Glimpse::near`] finds the
    /// passages by that mean the same.
    ///
    /// # Errors
    ///
    /// The model failed on it.
    ///
    /// [`Glimpse::near`]: crate::Glimpse::near
    pub fn embed(&self, text: &str) -> Result<Option<Vec<f32>>, IndexError> {
        match self {
            Self::Lexical | Self::Given(_) => Ok(None),
            Self::Embedded(embedder) => Ok(Some(embedder.embed(text)?.as_slice().to_vec())),
        }
    }

    /// Whether the vector `row`, as little-endian `f32`s, may come with a
    /// document.
    pub(super) fn takes(&self, row: &[u8]) -> bool {
        let length = usize::from(match self {
            Self::Given(length) => *length,
            Self::Lexical | Self::Embedded(_) => 0,
        });
        length != 0 && Some(row.len()) == length.checked_mul(size_of::<f32>())
    }

    /// The embedding of each of `texts`, in order; `None` each when the
    /// index does not embed.
    pub(super) fn encode(&self, texts: &[&str]) -> Result<Vec<Option<Dense>>, EmbedError> {
        let Self::Embedded(embedder) = self else {
            return Ok(texts.iter().map(|_| None).collect());
        };
        let threads = thread::available_parallelism().map_or(1, NonZero::get);
        let share = texts.len().div_ceil(threads).max(1);
        thread::scope(|scope| {
            let workers: Vec<_> = texts
                .chunks(share)
                .map(|part| scope.spawn(move || embed_all(embedder, part)))
                .collect();
            let mut all = Vec::with_capacity(texts.len());
            for worker in workers {
                match worker.join() {
                    Ok(part) => all.extend(part?),
                    Err(panicked) => std::panic::resume_unwind(panicked),
                }
            }
            Ok(all)
        })
    }

    /// The query as the index searches with it, when the index embeds.
    pub(super) fn query(&self, text: &str) -> Result<Option<Probe>, EmbedError> {
        match self {
            Self::Lexical | Self::Given(_) => Ok(None),
            Self::Embedded(embedder) if embedder.reranks() => {
                Ok(Some(Probe::Late(embedder.query(text)?)))
            }
            Self::Embedded(embedder) => Ok(Some(Probe::Plain(
                embedder.embed(text)?.as_slice().to_vec(),
            ))),
        }
    }

    /// How well `passage` answers `probe` by late interaction, when both
    /// carry late-interaction vectors.
    pub(super) fn rerank(
        &self,
        probe: &Probe,
        passage: Option<&LateVectors>,
    ) -> Result<Option<f32>, EmbedError> {
        let (Self::Embedded(embedder), Probe::Late(query)) = (self, probe) else {
            return Ok(None);
        };
        passage.map(|late| embedder.rerank(query, late)).transpose()
    }
}

/// How far a query's embedding moves [`toward`] others: they count so much
/// for each 1 that it counts. 1 did as well on products, and took 0.007
/// nDCG@10 from questions to an encyclopedia.
const TOWARD: f32 = 0.5;

/// The embedding `query` moved toward the mean of `rows`, embeddings as
/// little-endian `f32`s (Rocchio's relevance feedback).
#[expect(
    clippy::float_arithmetic,
    reason = "embeddings are vectors of floats, and this adds some"
)]
pub(super) fn toward(query: &[f32], rows: &[impl AsRef<[u8]>]) -> Vec<f32> {
    let count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    let share = TOWARD / f32::from(count.max(1));
    let mut moved = query.to_vec();
    for row in rows {
        let (values, _) = row.as_ref().as_chunks();
        for (sum, value) in moved.iter_mut().zip(values) {
            *sum = share.mul_add(f32::from_le_bytes(*value), *sum);
        }
    }
    moved
}

fn embed_all(embedder: &Embedder, texts: &[&str]) -> Result<Vec<Option<Dense>>, EmbedError> {
    texts
        .iter()
        .map(|text| {
            let dense = if embedder.reranks() {
                let (embedding, late) = embedder.passage(text)?;
                Dense::of(&embedding, Some(late))
            } else {
                Dense::of(&embedder.embed(text)?, None)
            };
            Ok(Some(dense))
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use std::error::Error;
    use std::fs;
    use std::sync::Arc;

    use oleaph_infer::{Digest, Embedder, ModelFile};

    use super::{Encoder, toward};

    /// The tiny random model `oleaph-infer`'s tests use.
    const TINY: &[u8] = include_bytes!("../../../infer/tests/tiny.glevemb1");

    /// The same model without its late-interaction head.
    const PLAIN: &[u8] = include_bytes!("../../../infer/tests/plain.glevemb1");

    pub(in crate::index) fn tiny() -> Result<Arc<Embedder>, Box<dyn Error>> {
        open(TINY)
    }

    fn open(image: &[u8]) -> Result<Arc<Embedder>, Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("model.glevemb1");
        fs::write(&path, image)?;
        Ok(Arc::new(Embedder::open(&ModelFile::new(
            path,
            Digest::of(image),
        ))?))
    }

    #[test]
    fn a_query_moves_by_half_the_mean_of_others() {
        let row = |values: [f32; 2]| values.map(f32::to_le_bytes).concat();
        let query = [1.0, 0.0];
        let rows = [row([1.0, 4.0]), row([3.0, 0.0])];
        assert_eq!(toward(&query, &rows), [2.0, 1.0]);
        assert_eq!(toward(&query, &rows[..1]), [1.5, 2.0], "one alone");
        assert_eq!(toward(&query, &rows[..0]), query, "toward none");
    }

    #[test]
    fn a_model_without_a_late_interaction_head_embeds_and_does_not_rerank() {
        let model = open(PLAIN).unwrap();
        let encoder = Encoder::Embedded(Arc::clone(&model));
        let text = "the ship opened the harbour";
        let probe = encoder.query(text).unwrap().unwrap();
        let expected = model.embed(text).unwrap();
        assert_eq!(probe.embedding(), expected.as_slice(), "its embedding");
        let passages = encoder.encode(&[text]).unwrap();
        let dense = passages.first().and_then(Option::as_ref);
        assert!(dense.is_some(), "embedded");
        assert_eq!(
            encoder
                .rerank(&probe, dense.and_then(|dense| dense.late.as_ref()))
                .unwrap(),
            None,
            "nothing to rerank by"
        );
    }

    #[test]
    fn an_embedded_index_embeds_queries_and_passages_with_its_model() {
        let model = tiny().unwrap();
        let encoder = Encoder::Embedded(Arc::clone(&model));
        let text = "the ship opened the harbour";
        let expected = model.embed(text).unwrap().as_slice().to_vec();
        let probe = encoder.query(text).unwrap().unwrap();
        assert_eq!(
            probe.embedding(),
            expected.as_slice(),
            "the query's embedding"
        );
        let texts = ["which nerve signal", text, "is in the brain"];
        let rows: Vec<Option<Vec<u8>>> = encoder
            .encode(&texts)
            .unwrap()
            .iter()
            .map(|dense| dense.as_ref().map(|d| d.row.clone()))
            .collect();
        let bytes: Vec<u8> = expected
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.get(1), Some(&Some(bytes)));
        assert!(rows.iter().all(Option::is_some), "every passage embedded");
        let passages = encoder.encode(&[text, "which nerve signal"]).unwrap();
        let scores: Vec<Option<f32>> = passages
            .iter()
            .map(|dense| {
                let late = dense.as_ref().and_then(|dense| dense.late.as_ref());
                encoder.rerank(&probe, late).unwrap()
            })
            .collect();
        let late = model.passage(text).unwrap().1;
        let query = model.query(text).unwrap();
        assert_eq!(
            scores.first(),
            Some(&Some(model.rerank(&query, &late).unwrap())),
            "a passage reranks as the model scores it"
        );
        assert!(scores.iter().all(Option::is_some), "every passage reranks");
    }

    #[test]
    fn a_lexical_index_embeds_nothing() {
        assert!(
            Encoder::Lexical.query("words").unwrap().is_none(),
            "no query embedding"
        );
        let rows = Encoder::Lexical.encode(&["a", "b"]).unwrap();
        assert!(
            rows.len() == 2 && rows.iter().all(Option::is_none),
            "no embeddings"
        );
    }
}
