//! The index: passages, their lexical index and their embeddings.

mod dense;
mod fuse;
mod part;
mod snapshot;
mod tiers;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use blake3::Hash;
use concorde_segment::{BuildError, CorruptSegment, DuplicateField, MergeError};
use oleaph_infer::EmbedError;
use oleaph_storage::Version;

use crate::passage::passages;
use crate::text::text_of;

pub use dense::Encoder;
use part::{Cut, Part};
use snapshot::Snapshot;

/// The most documents [`Index::settle`] takes in before searches see them.
const AT_ONCE: usize = 1024;

/// Changed documents by key: each with its value now, or `None` where it was
/// deleted.
type Changes = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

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
    /// A passage whose document held the same text before is not embedded
    /// again.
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
        self.take(at, &changes.into_iter().collect())?;
        Ok(Applied::Indexed)
    }

    /// Makes the index hold `documents` (each a key and its value) and no
    /// other, as they are at version `at`, whatever it held and at whatever
    /// version: for a state that took another's place, where what changed is
    /// not known.
    ///
    /// Only documents whose value is not the one indexed are read and
    /// embedded. Searches stop finding those that are gone first, then see
    /// the others a few at a time, and the watermark moves once all are in.
    ///
    /// # Errors
    ///
    /// As [`Index::apply`]. The index then holds some of the documents, and
    /// settling again goes on from there.
    pub fn settle(
        &self,
        at: Version,
        documents: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<(), IndexError> {
        let _applying = held(&self.applying);
        let documents: BTreeMap<Vec<u8>, Vec<u8>> = documents.into_iter().collect();
        let gone: Changes = self
            .snapshot()
            .documents()?
            .into_iter()
            .filter(|key| !documents.contains_key(key))
            .map(|key| (key, None))
            .collect();
        self.take(self.watermark(), &gone)?;
        let mut documents = documents.into_iter().peekable();
        while documents.peek().is_some() {
            let changes = self.unlike(documents.by_ref().take(AT_ONCE).collect())?;
            self.take(self.watermark(), &changes)?;
        }
        self.take(at, &Changes::new())
    }

    /// Those of `documents` whose value is not the one indexed.
    fn unlike(&self, documents: BTreeMap<Vec<u8>, Vec<u8>>) -> Result<Changes, IndexError> {
        let keys: BTreeSet<&[u8]> = documents.keys().map(Vec::as_slice).collect();
        let held: BTreeSet<Vec<u8>> = self
            .snapshot()
            .values_at(&keys)?
            .into_iter()
            .filter(|(key, value)| {
                documents
                    .get(*key)
                    .is_some_and(|now| blake3::hash(now) == *value)
            })
            .map(|(key, _)| key.to_vec())
            .collect();
        Ok(documents
            .into_iter()
            .filter(|(key, _)| !held.contains(key))
            .map(|(key, value)| (key, Some(value)))
            .collect())
    }

    /// Puts `changes` in, with the watermark `at`. Batches call it in turn.
    fn take(&self, at: Version, changes: &Changes) -> Result<(), IndexError> {
        let keys: BTreeSet<&[u8]> = changes.keys().map(Vec::as_slice).collect();
        let part = Part::of(self.cut(changes, &keys)?)?;
        self.change(|current| current.after(at, &keys, part))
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

    /// The documents of `changes`, which are at `keys`, that have text, cut
    /// into passages and embedded.
    fn cut(&self, changes: &Changes, keys: &BTreeSet<&[u8]>) -> Result<Vec<Cut>, IndexError> {
        let texts: Vec<(&[u8], Hash, Vec<String>)> = changes
            .iter()
            .filter_map(|(key, value)| {
                let value = value.as_deref()?;
                Some((
                    key.as_slice(),
                    blake3::hash(value),
                    passages(&text_of(value)?),
                ))
            })
            .collect();
        let mut embeddings = self.snapshot().embeddings_at(keys)?;
        let fresh: BTreeSet<&str> = texts
            .iter()
            .flat_map(|(_, _, passages)| passages.iter().map(String::as_str))
            .filter(|&text| !embeddings.contains_key(text))
            .collect();
        let fresh: Vec<&str> = fresh.into_iter().collect();
        let embedded = self.encoder.encode(&fresh)?;
        embeddings.extend(
            fresh
                .into_iter()
                .zip(embedded)
                .filter_map(|(text, dense)| Some((text.to_owned(), Arc::new(dense?)))),
        );
        texts
            .into_iter()
            .map(|(key, value, passages)| {
                let passages = passages
                    .into_iter()
                    .map(|text| {
                        let dense = embeddings.get(&text).map(Arc::clone);
                        (text, dense)
                    })
                    .collect();
                Cut::new(key, value, passages)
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
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use oleaph_storage::Version;

    use super::dense::{Dense, Encoder, tests::tiny};
    use super::{Applied, Index};

    fn put(key: &str, value: &str) -> (Vec<u8>, Vec<u8>) {
        (key.as_bytes().to_vec(), value.as_bytes().to_vec())
    }

    /// The embeddings the index keeps of the documents at `keys`, by text.
    fn embeddings(index: &Index, keys: &[&str]) -> BTreeMap<String, Arc<Dense>> {
        let keys: BTreeSet<&[u8]> = keys.iter().map(|key| key.as_bytes()).collect();
        index.snapshot().embeddings_at(&keys).unwrap()
    }

    /// A value of two passages, each a line too long to share one.
    fn lines(first: &str, second: &str) -> String {
        format!("{}\n{}", first.repeat(200), second.repeat(200))
    }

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

    #[test]
    fn a_passage_left_as_it_was_is_not_embedded_again() {
        let index = Index::new(Encoder::Embedded(tiny().unwrap()));
        let apply = |at: u64, value: &str| {
            let (key, value) = put("doc", value);
            let applied = index.apply(Version::new(at), [(key, Some(value))]);
            assert_eq!(applied.unwrap(), Applied::Indexed);
        };
        apply(1, &lines("a", "b"));
        let before = embeddings(&index, &["doc"]);
        assert_eq!(before.len(), 2, "two passages");
        apply(2, &lines("a", "c"));
        let after = embeddings(&index, &["doc"]);
        let [a, b, c] = ["a", "b", "c"].map(|letter| letter.repeat(200));
        assert_eq!(after.keys().collect::<Vec<_>>(), [&a, &c]);
        assert!(!after.contains_key(&b), "the old passage is gone");
        assert!(Arc::ptr_eq(&before[&a], &after[&a]), "the same embedding");
    }

    #[test]
    fn settling_takes_in_only_what_differs() {
        let index = Index::new(Encoder::Embedded(tiny().unwrap()));
        let first = [put("a", "ship"), put("b", "nerve"), put("c", "brain")];
        index.settle(Version::new(5), first).unwrap();
        assert_eq!(index.watermark(), Version::new(5));
        let before = index.snapshot();
        index
            .settle(
                Version::new(3),
                [put("a", "ship"), put("b", "signal"), put("d", "opened")],
            )
            .unwrap();
        assert_eq!(index.watermark(), Version::new(3), "as told, though older");
        let keys: BTreeSet<Vec<u8>> = index.snapshot().documents().unwrap().into_iter().collect();
        assert_eq!(
            keys,
            ["a", "b", "d"].map(|key| key.as_bytes().to_vec()).into()
        );
        let wanted: BTreeSet<&[u8]> = [b"a".as_slice()].into();
        let was = before.embeddings_at(&wanted).unwrap();
        let is = embeddings(&index, &["a"]);
        assert!(Arc::ptr_eq(&was["ship"], &is["ship"]), "left in its part");
        assert_eq!(
            embeddings(&index, &["b"]).keys().collect::<Vec<_>>(),
            ["signal"]
        );
    }
}
