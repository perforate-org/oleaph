//! The index: passages, their lexical index and their embeddings.

mod dense;
mod fuse;
mod lexical;

use std::collections::BTreeMap;

use concorde_segment::{BuildError, CorruptSegment, DuplicateField, MergeError};
use oleaph_infer::EmbedError;
use oleaph_storage::Version;

use crate::analyze::terms;
use crate::passage::passages;
use crate::text::text_of;

use dense::Dense;
pub use dense::Encoder;
use lexical::Lexical;

/// The passages a search looks at in each ranking before fusing them, at
/// least.
const CANDIDATES: usize = 50;

/// A replica's search index over the documents of a key range.
///
/// It changes by [`Index::apply`], one batch of changed keys at a version,
/// in version order, and searches with [`Index::search`].
#[derive(Debug)]
pub struct Index {
    encoder: Encoder,
    lexical: Lexical,
    /// Each passage, by its key: the document's key and the passage's
    /// number (see [`passage_key`]).
    passages: BTreeMap<Vec<u8>, Passage>,
    /// How many passages each indexed document has.
    counts: BTreeMap<Vec<u8>, u16>,
    watermark: Version,
}

#[derive(Debug)]
struct Passage {
    text: String,
    dense: Option<Dense>,
}

/// What [`Index::apply`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// The index holds the changes, and its watermark is their version.
    Indexed,
    /// The index was already at or past the version, and did nothing.
    Already,
}

/// A passage that matched a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    key: Vec<u8>,
    passage: u16,
    text: String,
    score: u32,
}

impl Hit {
    /// The key of the document the passage is in.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// The passage's number within its document, from 0.
    #[must_use]
    pub const fn passage(&self) -> u16 {
        self.passage
    }

    /// The passage's text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The fused score: higher ranks first. Scores compare only within one
    /// search.
    #[must_use]
    pub const fn score(&self) -> u32 {
        self.score
    }
}

/// Why the index could not apply changes or search.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IndexError {
    /// The embedding model failed on a passage or the query.
    #[error(transparent)]
    Embed(#[from] EmbedError),
    /// A lexical segment could not be written.
    #[error("writing a segment: {0}")]
    Build(#[from] BuildError),
    /// A lexical segment this index wrote reads back damaged.
    #[error("reading a segment: {0}")]
    Corrupt(#[from] CorruptSegment),
    /// Lexical segments could not be merged.
    #[error("merging segments: {0}")]
    Merge(#[from] MergeError),
    /// The lexical schema named a field twice.
    #[error("the lexical schema: {0:?}")]
    Schema(DuplicateField),
    /// A document's text cuts into more passages than a passage number
    /// holds.
    #[error("a document has more than {} passages", u16::MAX)]
    TooManyPassages,
}

impl Index {
    /// An empty index at version 0 that embeds passages with `encoder`.
    #[must_use]
    pub fn new(encoder: Encoder) -> Self {
        Self {
            encoder,
            lexical: Lexical::default(),
            passages: BTreeMap::new(),
            counts: BTreeMap::new(),
            watermark: Version::default(),
        }
    }

    /// The newest version whose changes the index holds.
    #[must_use]
    pub const fn watermark(&self) -> Version {
        self.watermark
    }

    /// How many passages the index holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.passages.len()
    }

    /// Whether the index holds no passage.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.passages.is_empty()
    }

    /// Takes in the keys that changed at version `at`: each key with its
    /// value then, or `None` where it was deleted. A key listed twice takes
    /// its last value. Versions must come in order: a batch at or below the
    /// watermark changes nothing.
    ///
    /// # Errors
    ///
    /// The model failed on a passage, or a lexical segment could not be
    /// written or merged. The index is then as it was, except after a
    /// failed merge, which leaves the changes applied and the segments
    /// unmerged.
    pub fn apply(
        &mut self,
        at: Version,
        changes: impl IntoIterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    ) -> Result<Applied, IndexError> {
        if at <= self.watermark {
            return Ok(Applied::Already);
        }
        let changes: BTreeMap<Vec<u8>, Option<Vec<u8>>> = changes.into_iter().collect();
        let mut counts = Vec::new();
        let mut fresh: Vec<(Vec<u8>, String)> = Vec::new();
        for (key, value) in &changes {
            let cut = value
                .as_deref()
                .and_then(text_of)
                .map(|text| passages(&text))
                .unwrap_or_default();
            let count = u16::try_from(cut.len()).map_err(|_| IndexError::TooManyPassages)?;
            counts.push((key.clone(), count));
            fresh.extend(
                (0..count)
                    .zip(cut)
                    .map(|(number, text)| (passage_key(key, number), text)),
            );
        }
        let texts: Vec<&str> = fresh.iter().map(|(_, text)| text.as_str()).collect();
        let embedded = self.encoder.encode(&texts)?;
        let analyzed: Vec<(Vec<u8>, Vec<String>)> = fresh
            .iter()
            .map(|(key, text)| (key.clone(), terms(text)))
            .collect();
        let segment = Lexical::write(analyzed)?;
        let gone: Vec<Vec<u8>> = changes
            .keys()
            .filter_map(|key| self.counts.get(key).map(|&count| (key, count)))
            .flat_map(|(key, count)| (0..count).map(move |number| passage_key(key, number)))
            .collect();
        self.lexical.forget(&gone)?;
        for key in &gone {
            let _gone: Option<Passage> = self.passages.remove(key);
        }
        for (key, count) in counts {
            let _was: Option<u16> = if count == 0 {
                self.counts.remove(&key)
            } else {
                self.counts.insert(key, count)
            };
        }
        for ((key, text), dense) in fresh.into_iter().zip(embedded) {
            let _was: Option<Passage> = self.passages.insert(key, Passage { text, dense });
        }
        self.watermark = at;
        self.lexical.push(segment)?;
        Ok(Applied::Indexed)
    }

    /// The `k` passages that best match `query`, best first: the passages
    /// BM25 ranks highest for its words and, when the index embeds, those
    /// nearest its embedding, fused by their normalized scores; then, when
    /// the model has a late-interaction head, the best of them reranked by
    /// it.
    ///
    /// # Errors
    ///
    /// The model failed on the query or a passage's late-interaction
    /// vectors, or a lexical segment reads back damaged.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<Hit>, IndexError> {
        let wanted = CANDIDATES.max(k);
        let lexical = self.lexical.search(&terms(query), wanted)?;
        let probe = self.encoder.query(query)?;
        let nearest = probe.as_ref().map(|probe| {
            let embedded = self
                .passages
                .iter()
                .filter_map(|(key, passage)| Some((key, passage.dense.as_ref()?)));
            fuse::nearest(embedded, probe.embedding(), wanted)
        });
        let fused = fuse::hybrid(&lexical, nearest.as_deref(), wanted);
        let mut ranked = match &probe {
            Some(probe) => {
                let late = fused
                    .iter()
                    .map(|(key, _)| {
                        let dense = self.passages.get(key).and_then(|p| p.dense.as_ref());
                        self.encoder.rerank(probe, dense)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                fuse::rerank(fused, &late)
            }
            None => fused,
        };
        ranked.truncate(k);
        Ok(ranked
            .into_iter()
            .filter_map(|(key, score)| {
                let passage = self.passages.get(&key)?;
                let (document, number) = split_passage_key(&key)?;
                Some(Hit {
                    key: document.to_vec(),
                    passage: number,
                    text: passage.text.clone(),
                    score: fuse::fixed(score),
                })
            })
            .collect())
    }
}

/// The key of passage `number` of the document at `key`: the document's
/// key, then the number big-endian, so a document's passages sort together
/// and in order.
fn passage_key(key: &[u8], number: u16) -> Vec<u8> {
    let mut passage = Vec::with_capacity(key.len().saturating_add(2));
    passage.extend_from_slice(key);
    passage.extend_from_slice(&number.to_be_bytes());
    passage
}

/// The document's key and the passage's number in a [`passage_key`].
fn split_passage_key(passage: &[u8]) -> Option<(&[u8], u16)> {
    let (document, number) = passage.split_last_chunk::<2>()?;
    Some((document, u16::from_be_bytes(*number)))
}
