//! The text embedder: a `GLEVEMB1` image of glev's embedding runtime.

use std::fmt;

use glev_infer::assets::Layout;
use glev_infer::late::LateInteraction;
use glev_infer::text::TextEmbedder;

use crate::digest::Digest;
use crate::model::{LoadError, ModelFile};

/// Turns text into vectors with an embedding model held as a file.
pub struct Embedder {
    text: TextEmbedder,
    digest: Digest,
}

impl fmt::Debug for Embedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Embedder")
            .field("dims", &self.dims())
            .field("late", &self.late().map(|late| late.config().dims))
            .finish_non_exhaustive()
    }
}

impl Embedder {
    /// Loads the embedding model in `file`, a `GLEVEMB1` image: its
    /// tokenizer and weight pack behind one header.
    ///
    /// # Errors
    ///
    /// [`LoadError::Read`] or [`LoadError::Mismatch`] as
    /// [`ModelFile`] reads it; [`LoadError::Malformed`] when the bytes
    /// are not an embedding image.
    pub fn open(file: &ModelFile) -> Result<Self, LoadError> {
        let image = file.read()?;
        let (tokenizer, pack) = parts(&image)?;
        let text = glev_infer::assets::load(tokenizer, pack).map_err(LoadError::Malformed)?;
        Ok(Self {
            text,
            digest: file.digest(),
        })
    }

    /// The digest that names the model. Two models with the same make the
    /// same vectors.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Dimensions of an [`Embedding`].
    #[must_use]
    pub fn dims(&self) -> usize {
        self.text.model().dims()
    }

    /// The unit-length embedding of `text`.
    ///
    /// # Errors
    ///
    /// The text does not tokenize, or the model fails on it.
    pub fn embed(&self, text: &str) -> Result<Embedding, EmbedError> {
        self.text.embed(text).map(Embedding).map_err(EmbedError)
    }

    /// The embedding of a query and its late-interaction vectors, from
    /// one pass of the model.
    ///
    /// # Errors
    ///
    /// The model carries no late-interaction head, the text does not
    /// tokenize, or the model fails on it.
    pub fn query(&self, text: &str) -> Result<Query, EmbedError> {
        let (embedding, late) = self.text.embed_with_late(text).map_err(EmbedError)?;
        Ok(Query {
            embedding: Embedding(embedding),
            late,
        })
    }

    /// The embedding of a passage and the compact late-interaction
    /// vectors an index keeps beside it, from one pass of the model.
    ///
    /// # Errors
    ///
    /// As for [`Self::query`].
    pub fn passage(&self, text: &str) -> Result<(Embedding, LateVectors), EmbedError> {
        let (embedding, projected) = self.text.embed_with_late(text).map_err(EmbedError)?;
        let late = self.late_head()?;
        Ok((Embedding(embedding), LateVectors(late.pack(&projected))))
    }

    /// How well `passage` answers `query` by late interaction: the sum
    /// over the query's vectors of the best match among the passage's.
    ///
    /// # Errors
    ///
    /// The model carries no late-interaction head, or `passage` was not
    /// made by this model's head.
    pub fn rerank(&self, query: &Query, passage: &LateVectors) -> Result<f32, EmbedError> {
        self.late_head()?
            .score(&query.late, &passage.0)
            .map_err(EmbedError)
    }

    /// Whether the model carries a late-interaction head, so that
    /// [`Self::query`], [`Self::passage`] and [`Self::rerank`] work.
    #[must_use]
    pub fn reranks(&self) -> bool {
        self.late().is_some()
    }

    fn late(&self) -> Option<&LateInteraction> {
        self.text.model().late()
    }

    fn late_head(&self) -> Result<&LateInteraction, EmbedError> {
        self.late()
            .ok_or_else(|| EmbedError("this embedding model has no late-interaction head".into()))
    }
}

/// The tokenizer and the weight pack of a `GLEVEMB1` image.
fn parts(image: &[u8]) -> Result<(&[u8], &[u8]), LoadError> {
    let malformed = || LoadError::Malformed("not a GLEVEMB1 image".into());
    let (header, _) = image.split_first_chunk().ok_or_else(malformed)?;
    let layout = Layout::parse(header).map_err(LoadError::Malformed)?;
    if u64::try_from(image.len()) != Ok(layout.image_len()) {
        return Err(LoadError::Malformed(
            "the image's length is not the one its header gives".into(),
        ));
    }
    let part = |(start, len): (u64, u64)| {
        let start = usize::try_from(start).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        image.get(start..end)
    };
    let tokenizer = part(layout.tokenizer()).ok_or_else(malformed)?;
    let pack = part(layout.pack()).ok_or_else(malformed)?;
    Ok((tokenizer, pack))
}

/// A unit-length text embedding, compared with others by dot product.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedding(Vec<f32>);

impl Embedding {
    /// The vector's components.
    #[must_use]
    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }
}

/// A query ready to rerank passages: its embedding and its projected
/// late-interaction vectors, kept unquantized.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    embedding: Embedding,
    late: Vec<f32>,
}

impl Query {
    /// The query's embedding, for the vector search before reranking.
    #[must_use]
    pub const fn embedding(&self) -> &Embedding {
        &self.embedding
    }
}

/// A passage's late-interaction vectors in the fixed-size form an index
/// stores: at most the head's cap of vectors, each a centroid id and two
/// bits per dimension of residual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateVectors(Vec<u32>);

impl LateVectors {
    /// Vectors an index stored as `words`; [`Embedder::rerank`] checks
    /// that they have the shape of the model's head.
    #[must_use]
    pub const fn from_words(words: Vec<u32>) -> Self {
        Self(words)
    }

    /// The stored words.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.0
    }
}

/// The model failed on a text, as glev's runtime words it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("embedding failed: {0}")]
#[non_exhaustive]
pub struct EmbedError(String);
