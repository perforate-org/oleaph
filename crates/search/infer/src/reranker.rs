//! The reranker: a small cross-encoder in a `GLEVEMB1` image, run by glev's
//! embedding runtime.

use std::fmt;

use glev_infer::text::TextRanker;

use crate::digest::Digest;
use crate::model::{LoadError, ModelFile};

/// How many characters of a question are read, from its front: past what
/// anyone types, and few enough that reading them again with every passage
/// takes a bounded time.
const MAX_QUESTION_CHARS: usize = 512;

/// Reads a question and a passage together, with a cross-encoder held as a
/// file, to tell how well the passage answers it.
///
/// An [`Embedder`](crate::Embedder) makes a passage's vectors before any
/// question is known; this reads the passage again for each question, which
/// finds the better order and takes milliseconds a passage.
pub struct Reranker {
    text: TextRanker,
    digest: Digest,
}

impl fmt::Debug for Reranker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reranker")
            .field("digest", &self.digest)
            .finish_non_exhaustive()
    }
}

impl Reranker {
    /// Loads the cross-encoder in `file`, a `GLEVEMB1` image: its tokenizer
    /// and weight pack behind one header.
    ///
    /// # Errors
    ///
    /// [`LoadError::Read`] or [`LoadError::Mismatch`] as [`ModelFile`]
    /// reads it; [`LoadError::Malformed`] when the bytes are not the image
    /// of a cross-encoder.
    pub fn open(file: &ModelFile) -> Result<Self, LoadError> {
        Ok(Self {
            text: file.image(glev_infer::assets::load_ranker)?,
            digest: file.digest(),
        })
    }

    /// How well `passage` answers `question`: a log-odds, so higher is
    /// better and 0 is even. Of a longer question, its first 512 characters
    /// are read.
    ///
    /// # Errors
    ///
    /// The texts do not tokenize, or the model fails on them.
    pub fn score(&self, question: &str, passage: &str) -> Result<f32, RerankError> {
        let end = question
            .char_indices()
            .nth(MAX_QUESTION_CHARS)
            .map_or(question.len(), |(at, _)| at);
        let question = question.get(..end).unwrap_or(question);
        self.text.score(question, passage).map_err(RerankError)
    }
}

/// The model failed on a question and a passage, as glev's runtime words it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("reranking failed: {0}")]
#[non_exhaustive]
pub struct RerankError(String);
