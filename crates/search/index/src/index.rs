//! The index: passages, their lexical index and their embeddings.

mod asked;
mod dense;
mod docids;
mod error;
mod folder;
mod fuse;
mod held;
mod key;
mod part;
mod scan;
mod snapshot;
mod stored;
mod tiers;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};

use oleaph_storage::{Seek, Seeking, Span, Version};

use crate::found::{Found, Hit};
use crate::passage::{CUTTING, passages};
use crate::query::Query;
use crate::reader::Reader;
use crate::text::Document;

pub use dense::Encoder;
pub use error::IndexError;
use folder::Folder;
use part::{Cut, Part};
use snapshot::fits::fits;
pub use snapshot::fits::{Among, Counting};
use snapshot::near::near;
use snapshot::{Scope, Snapshot};

/// The most documents [`Index::settle`] takes in before searches see them.
const AT_ONCE: usize = 1024;
/// The passages [`Index::embed`] embeds before searches see them, about: few
/// enough that what a save or merge waits for is short.
const EMBEDDED_AT_ONCE: usize = 256;

/// Changed documents by key: each with its value now, or `None` where it was
/// deleted.
type Changes = BTreeMap<Vec<u8>, Option<Document>>;

/// A replica's search index over the documents of a key range.
///
/// It changes by [`Index::apply`], one batch of changed keys at a version,
/// in version order, and searches with [`Index::search`]. Threads share it:
/// a search reads the index as the last batch left it, and waits for no
/// batch that is still being embedded nor for [`Index::tidy`].
#[derive(Debug)]
pub struct Index {
    encoder: Encoder,
    /// Where it is saved, if anywhere.
    folder: Option<Folder>,
    current: RwLock<Arc<Snapshot>>,
    /// Held to replace the current snapshot by one made from it.
    changing: Mutex<()>,
    /// Held through a batch, so that batches come in version order.
    applying: Mutex<()>,
    /// Held through merges and saves, so that no two take the same parts.
    tidying: Mutex<Filed>,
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

/// How far [`Index::embed`] came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
#[expect(clippy::exhaustive_enums, reason = "a caller goes on for one alone")]
pub enum Embedded {
    /// It embedded some passages, and others may be left.
    Some,
    /// Every passage is embedded, or the index does not embed.
    All,
}

/// What became of the index's files.
#[derive(Debug)]
enum Filed {
    /// They hold this snapshot.
    Saved(Weak<Snapshot>),
    /// They were removed, and are not to come back.
    Removed,
}

impl Default for Filed {
    fn default() -> Self {
        Self::Saved(Weak::new())
    }
}

impl Index {
    /// An empty index at version 0, in memory, that embeds passages with
    /// `encoder`.
    #[must_use]
    pub fn new(encoder: Encoder) -> Self {
        Self::holding(encoder, None, Snapshot::default())
    }

    /// The index last saved in the directory `dir`, or an empty one when none
    /// is there that `encoder` made, to be saved there by [`Index::save`].
    /// Only this index may use the directory.
    ///
    /// It holds the documents as they were then, less any whose files are
    /// damaged: [`Index::settle`] it before the first [`Index::apply`].
    ///
    /// # Errors
    ///
    /// When the directory cannot be made, read or cleared of what a crash
    /// left.
    pub fn open(encoder: Encoder, dir: &Path) -> Result<Self, IndexError> {
        let mut made = encoder.made();
        made.extend_from_slice(&CUTTING.to_le_bytes());
        let (folder, saved) = Folder::open(dir, made)?;
        Ok(Self::holding(encoder, Some(folder), saved.into()))
    }

    /// The version the index saved in `dir` was at, if one is.
    #[must_use]
    pub fn saved_at(dir: &Path) -> Option<Version> {
        Folder::watermark(dir)
    }

    fn holding(encoder: Encoder, folder: Option<Folder>, snapshot: Snapshot) -> Self {
        Self {
            encoder,
            folder,
            current: RwLock::new(Arc::new(snapshot)),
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
    /// They find its passages by their words from then on, and by meaning
    /// once [`Index::embed`] comes to them; a passage whose document held the
    /// same text before keeps its embedding.
    /// Each batch leaves a part behind; [`Index::tidy`] keeps them few.
    ///
    /// # Errors
    ///
    /// A lexical segment could not be written or read. The index is then as
    /// it was.
    pub fn apply<D: Into<Document>>(
        &self,
        at: Version,
        changes: impl IntoIterator<Item = (Vec<u8>, Option<D>)>,
    ) -> Result<Applied, IndexError> {
        let _applying = held(&self.applying);
        if at <= self.watermark() {
            return Ok(Applied::Already);
        }
        let changes = changes.into_iter();
        let changes = changes.map(|(key, document)| (key, document.map(Into::into)));
        self.take(at, &changes.collect())?;
        Ok(Applied::Indexed)
    }

    /// Makes the index hold `documents` (each a key and its value) and no
    /// other, as they are at version `at`, whatever it held and at whatever
    /// version: for a state that took another's place, where what changed is
    /// not known.
    ///
    /// Only documents whose value is not the one indexed are read. Searches stop finding those that are gone first, then see
    /// the others a few at a time, and the watermark moves once all are in.
    ///
    /// # Errors
    ///
    /// As [`Index::apply`]. The index then holds some of the documents, and
    /// settling again goes on from there.
    pub fn settle<D: Into<Document>>(
        &self,
        at: Version,
        documents: impl IntoIterator<Item = (Vec<u8>, D)>,
    ) -> Result<(), IndexError> {
        let _applying = held(&self.applying);
        let documents = documents.into_iter();
        let documents = documents.map(|(key, document)| (key, document.into()));
        let documents: BTreeMap<Vec<u8>, Document> = documents.collect();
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
    fn unlike(&self, documents: BTreeMap<Vec<u8>, Document>) -> Result<Changes, IndexError> {
        let keys: BTreeSet<&[u8]> = documents.keys().map(Vec::as_slice).collect();
        let held: BTreeSet<Vec<u8>> = self
            .snapshot()
            .values_at(&keys)?
            .into_iter()
            .filter(|(key, value)| documents.get(*key).is_some_and(|now| now.hash() == *value))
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
        let filed = held(&self.tidying);
        if matches!(*filed, Filed::Removed) {
            return Ok(());
        }
        while let Some(merged) = self.snapshot().merge(self.folder.as_ref())? {
            self.change(|current| Ok(current.with(merged)))?;
        }
        drop(filed);
        Ok(())
    }

    /// Embeds some of the passages that batches left to be embedded, the
    /// newest first, so that searches find them by meaning too. It takes as
    /// long as the model does: batches and searches go on meanwhile.
    ///
    /// # Errors
    ///
    /// The model failed on a passage, or a lexical segment could not be read
    /// or written. The index then holds what it held.
    pub fn embed(&self) -> Result<Embedded, IndexError> {
        let filed = held(&self.tidying);
        let snapshot = self.snapshot();
        let keys = match (&self.encoder, &*filed) {
            (Encoder::Lexical | Encoder::Given(_), _) | (_, Filed::Removed) => BTreeSet::new(),
            (Encoder::Embedded(_), Filed::Saved(_)) => snapshot.unembedded(EMBEDDED_AT_ONCE)?,
        };
        if keys.is_empty() {
            return Ok(Embedded::All);
        }
        let keys: BTreeSet<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        let mut documents = snapshot.cut_at(&keys)?;
        documents.encode(&self.encoder)?;
        if let Some(part) = Part::of(documents)? {
            self.change(|current| current.embedded(&keys, part))?;
        }
        drop(filed);
        Ok(Embedded::Some)
    }

    /// Saves the index in its directory, if it has one, for [`Index::open`].
    /// The parts it had in memory are read from files from then on, all but
    /// their embeddings. Batches and searches go on meanwhile.
    ///
    /// # Errors
    ///
    /// A file could not be written, or a part read. What was saved before
    /// stays.
    pub fn save(&self) -> Result<(), IndexError> {
        let Some(folder) = &self.folder else {
            return Ok(());
        };
        let mut filed = held(&self.tidying);
        let Filed::Saved(saved) = &mut *filed else {
            return Ok(());
        };
        if let Some(part) = self.snapshot().file(folder)? {
            self.change(|current| Ok(current.with(part)))?;
        }
        let snapshot = self.snapshot();
        let latest = Arc::downgrade(&snapshot);
        if !saved.ptr_eq(&latest) {
            snapshot.save(folder)?;
            *saved = latest;
        }
        drop(filed);
        Ok(())
    }

    /// Removes what was saved of it, if anything, for good: it is not merged
    /// or saved from then on, so that another index may use the directory.
    /// Waits for a merge or save under way.
    ///
    /// # Errors
    ///
    /// The directory could not be removed.
    pub fn remove(&self) -> Result<(), IndexError> {
        let mut filed = held(&self.tidying);
        *filed = Filed::Removed;
        let removed = self.folder.as_ref().map_or(Ok(()), Folder::remove);
        drop(filed);
        removed
    }

    /// The `k` passages that best match `query`, best first.
    ///
    /// BM25 ranks documents for its words, whole, and each is found by the
    /// passage that has most of them. When the index embeds, the passages
    /// nearest the query's embedding are found too, and a document may then be
    /// found by several. Each passage found is scored by its nearness and
    /// its document's rank by words together, or by words alone until it is
    /// embedded; and when the model has a late-interaction head, the best are
    /// reranked by it. A model's search looks twice: what is nearest the query
    /// and the best it found at first comes first.
    ///
    /// The last word stands for those it starts as well, unless a space ends
    /// the query; and a word that no document has, or few beside another
    /// like it, for those it was likely mistyped for.
    ///
    /// # Errors
    ///
    /// The model failed on the query or a passage's late-interaction
    /// vectors, or a lexical segment reads back damaged.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<Hit>, IndexError> {
        self.snapshot()
            .search(&self.encoder, (query, Scope::Everything), k)
    }

    /// The documents that `query` asks for, each by its best passage, and how
    /// many there are.
    ///
    /// Without an order they come as [`Index::search`] ranks them, or as
    /// [`Index::search_reranked`] does when there is a `reader`. In an order
    /// come those alone that have the words, any of which may be mistyped or
    /// not all typed yet; where none has any, the best that are found by
    /// meaning.
    ///
    /// Those that have the words are what is counted too: as good as all of
    /// the words that the documents with most of them have. What ranks well
    /// without them is counted once the search has come to it.
    ///
    /// # Errors
    ///
    /// As [`Index::search_reranked`].
    pub fn find(&self, query: &Query, reader: Option<&Reader>) -> Result<Found, IndexError> {
        self.snapshot().find(&self.encoder, query, reader)
    }

    /// As [`Index::find`], in the documents of all of `indexes`, as if one
    /// held them: no two have a document of one key, and they embed alike.
    ///
    /// # Errors
    ///
    /// As [`Index::find`].
    pub fn find_in<'a>(
        indexes: impl IntoIterator<Item = &'a Self>,
        query: &Query,
        reader: Option<&Reader>,
    ) -> Result<Found, IndexError> {
        let mut indexes = indexes.into_iter();
        let Some(first) = indexes.next() else {
            return Ok(Found::default());
        };
        let more: Vec<Arc<Snapshot>> = indexes.map(Self::snapshot).collect();
        if more.is_empty() {
            return first.find(query, reader);
        }
        let together = first.snapshot().joined(&more);
        together.find(&first.encoder, query, reader)
    }

    /// How well each document `among` goes with `words`, the best first, by the
    /// score that BM25 has for it among all: greater than zero for those that
    /// have any of the words, and the others are left out.
    ///
    /// The words stand for themselves and their other forms: unlike
    /// [`Index::search`], this takes none for mistyped or not all typed yet.
    ///
    /// It is as if there were no documents but those `counted`: no other is told
    /// of, or has to do with a score.
    ///
    /// # Errors
    ///
    /// A lexical segment reads back damaged.
    pub fn fits(
        &self,
        words: &str,
        among: Among<'_>,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        fits(&self.snapshot(), words, among, counted)
    }

    /// The `most` documents nearest `vector`, the nearest first, each by the
    /// nearest of its passages and with the dot product of the two: their cosine,
    /// where both are as long as 1, as what a model makes is. A passage that is
    /// not [embedded](Index::embed) yet is none.
    ///
    /// It is as if there were no documents but those `counted`.
    ///
    /// # Errors
    ///
    /// A part of the index reads back damaged, or [`IndexError::Unlike`].
    pub fn near(
        &self,
        vector: &[f32],
        most: usize,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        near(&self.snapshot(), vector, most, counted)
    }

    /// The `k` passages that best match `query`, as [`Index::search`] ranks
    /// them, among those of the documents whose keys lie in `span`, as if the
    /// index held no others: whatever they are, they change neither what is
    /// found nor its order nor its scores. So the keys of one owner, say, can
    /// be searched for them without telling them of anyone else's.
    ///
    /// How long it takes still depends on all the words of the index. What
    /// was deleted in the span counts among its words until
    /// [`Index::tidy`] merges the part that held it.
    ///
    /// # Errors
    ///
    /// As [`Index::search`].
    pub fn search_alone(&self, query: &str, span: &Span, k: usize) -> Result<Vec<Hit>, IndexError> {
        self.snapshot()
            .search(&self.encoder, (query, Scope::Alone(span)), k)
    }

    /// The `k` passages that best match `query`, as [`Index::search`] finds
    /// them and `reader` then ranks the best 30: it reads each with what
    /// stands around it in its document, for how well it answers `query`.
    /// The rest, if `k` is more, follow as they were ranked.
    ///
    /// # Errors
    ///
    /// As [`Index::search`], and [`IndexError::Unread`] when `reader` did not
    /// read what was found.
    pub fn search_reranked(
        &self,
        query: &str,
        k: usize,
        reader: &Reader,
    ) -> Result<Vec<Hit>, IndexError> {
        self.snapshot()
            .search_reranked(&self.encoder, query, k, reader)
    }

    /// The documents of `changes`, which are at `keys`, that a search reads
    /// something in, cut into passages: those the documents had before with their embeddings.
    fn cut(&self, changes: &Changes, keys: &BTreeSet<&[u8]>) -> Result<Cut, IndexError> {
        let mut cut = Cut::default();
        let kept = changes.iter().filter_map(|(key, value)| {
            let value = value.as_ref()?;
            Some((key, value.hash(), value.contents()?))
        });
        for (key, hash, contents) in kept {
            let row = contents.row().map(<[u8]>::to_vec);
            if row.as_ref().is_some_and(|row| !self.encoder.takes(row)) {
                continue;
            }
            if let Some(row) = row {
                cut.place(key, &(hash, contents.into_facts()), &row);
            } else {
                let texts = (contents.title().to_owned(), passages(contents.text()));
                cut.add(key, &(hash, contents.into_facts()), texts);
            }
        }
        cut.embed(&self.snapshot().cut_at(keys)?.embeddings());
        Ok(cut)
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

/// The calls of apps search it, as [`Index::search_alone`] does; one that
/// fails answers as none would.
impl Seeking for Index {
    fn seek(&self, seek: &Seek) -> Option<Vec<oleaph_storage::Hit>> {
        let found = self.search_alone(seek.query(), seek.span(), seek.most().into());
        Some(found.ok()?.iter().map(Into::into).collect())
    }
}

/// `turn`, taken. A thread that panicked with it left nothing half done.
fn held<T>(turn: &Mutex<T>) -> MutexGuard<'_, T> {
    turn.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use oleaph_storage::Version;

    use super::dense::{Dense, Encoder, tests::tiny};
    use super::{Applied, Embedded, Hit, Index, Part};

    fn put(key: &str, value: &str) -> (Vec<u8>, Vec<u8>) {
        (key.as_bytes().to_vec(), value.as_bytes().to_vec())
    }

    /// The texts of the passages the index has embedded.
    fn embedded(index: &Index) -> Vec<String> {
        let snapshot = index.snapshot();
        let keys = snapshot.documents().unwrap();
        let keys = keys.iter().map(Vec::as_slice).collect();
        let embeddings = snapshot.cut_at(&keys).unwrap().embeddings();
        embeddings.into_keys().collect()
    }

    #[test]
    fn a_tidy_index_has_nothing_to_merge() {
        let index = Index::new(Encoder::Lexical);
        for at in 1..=8 {
            let change = (vec![at], Some(b"ship".to_vec()));
            let applied = index.apply(Version::new(at.into()), [change]).unwrap();
            assert_eq!(applied, Applied::Indexed);
        }
        assert!(
            index.snapshot().merge(None).unwrap().is_some(),
            "a full tier"
        );
        index.tidy().unwrap();
        assert!(index.snapshot().merge(None).unwrap().is_none(), "tidied");
        assert_eq!(index.len(), 8, "with all it held");
    }

    #[test]
    fn a_reranked_search_ranks_the_best_30_by_reading_them() {
        let index = Index::new(Encoder::Lexical);
        let words = ["ship", "nerve", "brain", "fire", "foam"];
        // The fewer other words, the better a match by words.
        let documents = (0..40_usize).map(|n| {
            let text = format!("sea {}", words.map(|word| word.repeat(1 + n % 2)).join(" "));
            put(
                &format!("{n:02}"),
                &format!("{text}{}", " harbour".repeat(n)),
            )
        });
        index.settle(Version::new(1), documents).unwrap();
        let reader = crate::reader::tests::tiny().unwrap();
        let found = index.search("sea", 40).unwrap();
        let reranked = index.search_reranked("sea", 40, &reader).unwrap();
        let keys = |hits: &[Hit]| {
            hits.iter()
                .map(|hit| hit.key().to_vec())
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&reranked[30..]), keys(&found[30..]), "not read");
        assert_ne!(keys(&reranked[..30]), keys(&found[..30]), "read");
        let sorted = |hits: &[Hit]| keys(hits).into_iter().collect::<BTreeSet<_>>();
        assert_eq!(sorted(&reranked[..30]), sorted(&found[..30]));
        assert!(reranked.is_sorted_by_key(|hit| std::cmp::Reverse(hit.score())));
        assert!(reranked[29].score() >= 1 << 23 && reranked[30].score() < 1 << 23);
        let three = index.search_reranked("sea", 3, &reader).unwrap();
        assert_eq!(three, reranked[..3], "of the same 30 read");
    }

    #[test]
    fn a_passage_keeps_its_embedding_while_its_document_has_its_text() {
        let index = Index::new(Encoder::Embedded(tiny().unwrap()));
        // A line each too long to share a passage.
        let [a, b, c] = ["a", "b", "c"].map(|letter| letter.repeat(200));
        let apply = |at: u64, key: &str, value: &str| {
            let (key, value) = put(key, value);
            let applied = index.apply(Version::new(at), [(key, Some(value))]);
            assert_eq!(applied.unwrap(), Applied::Indexed);
        };
        apply(1, "doc", &format!("{a}\n{b}"));
        assert!(embedded(&index).is_empty(), "words alone at first");
        assert_eq!(index.embed().unwrap(), Embedded::Some);
        assert_eq!(embedded(&index), [&*a, &*b]);
        assert_eq!(index.embed().unwrap(), Embedded::All);
        apply(2, "doc", &format!("{c}\n{a}"));
        assert_eq!(embedded(&index), [&*a], "though it moved");
        assert_eq!(index.embed().unwrap(), Embedded::Some);
        assert_eq!(embedded(&index), [&*a, &*c]);
        assert_eq!(index.len(), 2, "no passage twice");
    }

    #[test]
    fn a_document_that_changes_while_it_is_embedded_stays_changed() {
        let encoder = Encoder::Embedded(tiny().unwrap());
        let index = Index::new(encoder);
        let first = [put("a", "ship"), put("b", "nerve"), put("c", "brain")];
        index.settle(Version::new(1), first).unwrap();
        let before = index.snapshot();
        let keys: BTreeSet<&[u8]> = [b"a".as_slice(), b"b", b"c"].into();
        let mut documents = before.cut_at(&keys).unwrap();
        let dense = |text: &str| (text.to_owned(), Dense::new(vec![0; 4], None));
        documents.embed(&["ship", "nerve", "brain"].map(dense).into());
        let part = Part::of(documents).unwrap().unwrap();
        // `a` stays, `b` changes and `c` goes.
        let now = [put("a", "ship"), put("b", "signal")];
        index.settle(Version::new(2), now).unwrap();
        index
            .change(|current| current.embedded(&keys, part))
            .unwrap();
        assert_eq!(index.watermark(), Version::new(2));
        assert_eq!(index.len(), 2);
        assert_eq!(embedded(&index), ["ship"]);
        let found = |query: &str| index.search(query, 10).unwrap().len();
        assert_eq!((found("brain"), found("signal")), (1, 2), "`a` is near");
    }

    #[test]
    fn many_passages_are_embedded_some_at_a_time() {
        let index = Index::new(Encoder::Embedded(tiny().unwrap()));
        let documents = (0..300_u32).map(|n| put(&format!("{n:03}"), "ship"));
        index.settle(Version::new(1), documents).unwrap();
        assert_eq!(index.embed().unwrap(), Embedded::Some);
        let left = index.snapshot().unembedded(1000).unwrap().len();
        assert_eq!(left, 300 - 256);
        assert_eq!(index.embed().unwrap(), Embedded::Some);
        assert_eq!(index.embed().unwrap(), Embedded::All);
    }

    #[test]
    fn an_object_without_words_is_held_and_not_embedded() {
        let index = Index::new(Encoder::Embedded(tiny().unwrap()));
        let documents = [put("a", r#"{"price": 5}"#), put("b", "ship")];
        index.settle(Version::new(1), documents).unwrap();
        assert_eq!(index.embed().unwrap(), Embedded::Some);
        assert_eq!(index.embed().unwrap(), Embedded::All);
        assert_eq!(index.len(), 2);
        assert_eq!(embedded(&index), ["ship"]);
        assert_eq!(index.search("nerve", 10).unwrap().len(), 1, "`b` is near");
        let all = index.find(&crate::Query::new("", 10), None).unwrap();
        assert_eq!(all.total(), 2);
    }

    #[test]
    fn an_index_of_words_has_nothing_to_embed() {
        let index = Index::new(Encoder::Lexical);
        index.settle(Version::new(1), [put("a", "ship")]).unwrap();
        assert_eq!(index.embed().unwrap(), Embedded::All);
    }

    #[test]
    fn settling_takes_in_only_what_differs() {
        let index = Index::new(Encoder::Lexical);
        let first = [put("a", "ship"), put("b", "nerve"), put("c", "brain")];
        index.settle(Version::new(5), first).unwrap();
        assert_eq!(index.watermark(), Version::new(5));
        let now = [put("a", "ship"), put("b", "signal"), put("d", "opened")];
        let unlike = index
            .unlike(now.clone().map(|(key, value)| (key, value.into())).into())
            .unwrap();
        assert_eq!(
            unlike.keys().collect::<Vec<_>>(),
            [b"b", b"d"],
            "all but the one it holds"
        );
        index.settle(Version::new(3), now.clone()).unwrap();
        assert_eq!(index.watermark(), Version::new(3), "as told, though older");
        let keys: BTreeSet<Vec<u8>> = index.snapshot().documents().unwrap().into_iter().collect();
        assert_eq!(keys, now.map(|(key, _)| key).into());
    }

    #[test]
    fn an_index_is_saved_again_only_once_it_changed() {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
        index.settle(Version::new(1), [put("a", "ship")]).unwrap();
        index.save().unwrap();
        let written = |removed: bool| {
            let path = dir.path().join("index");
            if removed {
                std::fs::remove_file(&path).unwrap();
            }
            index.save().unwrap();
            path.exists()
        };
        assert!(!written(true), "nothing changed");
        index.settle::<Vec<u8>>(Version::new(2), []).unwrap();
        assert!(written(false), "a document is gone");
    }

    #[test]
    fn a_saved_index_keeps_no_old_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(Encoder::Lexical, dir.path()).unwrap();
        index.settle(Version::new(1), [put("a", "ship")]).unwrap();
        index.save().unwrap();
        let saved = Arc::downgrade(&index.snapshot());
        index.settle::<Vec<u8>>(Version::new(2), []).unwrap();
        assert!(saved.upgrade().is_none(), "its parts are let go");
    }
}
