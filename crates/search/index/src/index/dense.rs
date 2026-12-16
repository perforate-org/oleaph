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
