//! Embeddings of passages, made on as many threads as the machine has.

use std::num::NonZero;
use std::sync::Arc;
use std::thread;

use oleaph_infer::{EmbedError, Embedder, Embedding};

/// How an index embeds its passages.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Encoder {
    /// Not at all: the index searches words alone.
    Lexical,
    /// With this model: the index also searches by embedding.
    Embedded(Arc<Embedder>),
}

/// A passage's embedding, as little-endian `f32`s.
#[derive(Debug)]
pub(super) struct Dense(Vec<u8>);

impl Dense {
    fn of(embedding: &Embedding) -> Self {
        Self(
            embedding
                .as_slice()
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
        )
    }

    pub(super) fn row(&self) -> &[u8] {
        &self.0
    }
}

impl Encoder {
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

    /// The embedding of a query, when the index embeds.
    pub(super) fn query(&self, text: &str) -> Result<Option<Vec<f32>>, EmbedError> {
        match self {
            Self::Lexical => Ok(None),
            Self::Embedded(embedder) => Ok(Some(embedder.embed(text)?.as_slice().to_vec())),
        }
    }
}

fn embed_all(embedder: &Embedder, texts: &[&str]) -> Result<Vec<Option<Dense>>, EmbedError> {
    texts
        .iter()
        .map(|text| Ok(Some(Dense::of(&embedder.embed(text)?))))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::sync::Arc;

    use oleaph_infer::{Digest, Embedder, ModelFile};

    use super::Encoder;

    /// The tiny random model `oleaph-infer`'s tests use.
    const TINY: &[u8] = include_bytes!("../../../infer/tests/tiny.glevemb1");

    fn tiny() -> Result<Arc<Embedder>, Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("tiny.glevemb1");
        fs::write(&path, TINY)?;
        Ok(Arc::new(Embedder::open(&ModelFile::new(
            path,
            Digest::of(TINY),
        ))?))
    }

    #[test]
    fn an_embedded_index_embeds_queries_and_passages_with_its_model() {
        let model = tiny().unwrap();
        let encoder = Encoder::Embedded(Arc::clone(&model));
        let text = "the ship opened the harbour";
        let expected = model.embed(text).unwrap().as_slice().to_vec();
        assert_eq!(encoder.query(text).unwrap(), Some(expected.clone()));
        let texts = ["which nerve signal", text, "is in the brain"];
        let rows: Vec<Option<Vec<u8>>> = encoder
            .encode(&texts)
            .unwrap()
            .iter()
            .map(|dense| dense.as_ref().map(|d| d.row().to_vec()))
            .collect();
        let bytes: Vec<u8> = expected
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.get(1), Some(&Some(bytes)));
        assert!(rows.iter().all(Option::is_some), "every passage embedded");
    }

    #[test]
    fn a_lexical_index_embeds_nothing() {
        assert_eq!(Encoder::Lexical.query("words").unwrap(), None);
        let rows = Encoder::Lexical.encode(&["a", "b"]).unwrap();
        assert!(
            rows.len() == 2 && rows.iter().all(Option::is_none),
            "no embeddings"
        );
    }
}
