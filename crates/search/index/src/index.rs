//! The index: passages, their lexical index and their embeddings.

mod dense;
mod fuse;
mod part;
mod snapshot;
mod tiers;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use concorde_segment::{BuildError, CorruptSegment, DuplicateField, MergeError};
use oleaph_infer::EmbedError;
use oleaph_storage::Version;

use crate::passage::passages;
use crate::text::text_of;

pub use dense::Encoder;
use part::{Cut, Part};
use snapshot::Snapshot;

/// A replica's search index over the documents of a key range.
///
/// It changes by [`Index::apply`], one batch of changed keys at a version,
/// in version order, and searches with [`Index::search`]. Threads share it:
/// a search reads the index as the last batch left it, and waits for no
/// batch that is still being embedded nor for [`Index::tidy`].
#[derive(Debug)]
pub struct Index {
    encoder: Encoder,
    current: RwLock<Arc<Snapshot>>,
    /// Held to replace the current snapshot by one made from it.
    changing: Mutex<()>,
    /// Held through a batch, so that batches come in version order.
    applying: Mutex<()>,
    /// Held through a merge, so that no two take the same parts.
    tidying: Mutex<()>,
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
            current: RwLock::default(),
            changing: Mutex::default(),
            applying: Mutex::default(),
            tidying: Mutex::default(),
        }
    }

    /// The newest version whose changes the index holds.
    #[must_use]
    pub fn watermark(&self) -> Version {
        self.snapshot().watermark()
    }

    /// How many passages the index holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.snapshot().len()
    }

    /// Whether the index holds no passage.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Takes in the keys that changed at version `at`: each key with its
    /// value then, or `None` where it was deleted. A key listed twice takes
    /// its last value. Versions must come in order: a batch at or below the
    /// watermark changes nothing.
    ///
    /// Searches see the whole batch once it is in, and none of it before.
    /// Each batch leaves a part behind; [`Index::tidy`] keeps them few.
    ///
    /// # Errors
    ///
    /// The model failed on a passage, or a lexical segment could not be
    /// written or read. The index is then as it was.
    pub fn apply(
        &self,
        at: Version,
        changes: impl IntoIterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    ) -> Result<Applied, IndexError> {
        let _applying = held(&self.applying);
        if at <= self.watermark() {
            return Ok(Applied::Already);
        }
        let changes: BTreeMap<Vec<u8>, Option<Vec<u8>>> = changes.into_iter().collect();
        let part = Part::of(self.cut(&changes)?)?;
        let keys: BTreeSet<&[u8]> = changes.keys().map(Vec::as_slice).collect();
        self.change(|current| current.after(at, &keys, part))?;
        Ok(Applied::Indexed)
    }

    /// Merges the parts that batches left, until there are few for the
    /// passages they hold. It may take long on a large index: batches and
    /// searches go on meanwhile.
    ///
    /// # Errors
    ///
    /// A lexical segment could not be read, merged or written. The index
    /// then holds what it held, in as many parts as the merges so far left.
    pub fn tidy(&self) -> Result<(), IndexError> {
        let _tidying = held(&self.tidying);
        while let Some(merged) = self.snapshot().merge()? {
            self.change(|current| Ok(current.with(merged)))?;
        }
        Ok(())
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
        self.snapshot().search(&self.encoder, query, k)
    }

    /// The documents of `changes` that have text, cut into passages and
    /// embedded.
    fn cut(&self, changes: &BTreeMap<Vec<u8>, Option<Vec<u8>>>) -> Result<Vec<Cut>, IndexError> {
        let texts: Vec<(&Vec<u8>, Vec<String>)> = changes
            .iter()
            .filter_map(|(key, value)| Some((key, passages(&text_of(value.as_deref()?)?))))
            .collect();
        let all: Vec<&str> = texts
            .iter()
            .flat_map(|(_, passages)| passages.iter().map(String::as_str))
            .collect();
        let mut embedded = self.encoder.encode(&all)?.into_iter();
        texts
            .into_iter()
            .map(|(key, passages)| {
                let passages = passages.into_iter().zip(embedded.by_ref()).collect();
                Cut::new(key.clone(), passages)
            })
            .collect()
    }

    /// The index as the last change left it.
    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Puts what `next` makes of the current snapshot in its place.
    fn change(
        &self,
        next: impl FnOnce(&Snapshot) -> Result<Snapshot, IndexError>,
    ) -> Result<(), IndexError> {
        let _changing = held(&self.changing);
        let next = Arc::new(next(&self.snapshot())?);
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(())
    }
}

/// `turn`, taken. It guards no data, so a thread that panicked with it left
/// nothing half done.
fn held(turn: &Mutex<()>) -> MutexGuard<'_, ()> {
    turn.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Version;

    use super::dense::Encoder;
    use super::{Applied, Index};

    #[test]
    fn a_tidy_index_has_nothing_to_merge() {
        let index = Index::new(Encoder::Lexical);
        for at in 1..=8 {
            let change = (vec![at], Some(b"ship".to_vec()));
            let applied = index.apply(Version::new(at.into()), [change]).unwrap();
            assert_eq!(applied, Applied::Indexed);
        }
        assert!(index.snapshot().merge().unwrap().is_some(), "a full tier");
        index.tidy().unwrap();
        assert!(index.snapshot().merge().unwrap().is_none(), "tidied");
        assert_eq!(index.len(), 8, "with all it held");
    }
}
