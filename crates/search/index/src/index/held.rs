//! The parts an index holds: what was deleted from each since it was
//! written, and merging several into one.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{CorruptSegment, DeletedDocs, Deletions as _, Key, LiveDocs, View, merge};
use oleaph_codec::DecodeError;
use oleaph_storage::Span;
use sextant_index::U4Row;

use super::docids::Docids;
use super::error::IndexError;
use super::folder::{FileId, Folder, Listed};
use super::part::{Kept, Part, Passage, Walk};
use super::stored::{Section, Stored};
use super::tiers::Fill;
use crate::facts::{TermSpan, Way};
use crate::filter::Filter;

/// What was deleted from a part: documents, and all their passages.
#[derive(Debug, Clone)]
struct Gone {
    /// Those that are left.
    documents: LiveDocs,
    passages: DeletedDocs,
}

/// What a search looks among in a part: some documents, and all of their
/// passages.
#[derive(Debug)]
pub(super) struct Among {
    alone: Option<Stretch>,
    some: Option<Chosen>,
}

/// Documents that follow one another, deleted ones too. The search is as if
/// there were no others.
#[derive(Debug)]
struct Stretch {
    documents: Range<u32>,
    passages: Range<u32>,
}

/// Live documents here and there. What the other live ones hold still tells how
/// rare a word is.
#[derive(Debug)]
struct Chosen {
    documents: Docids,
    passages: Docids,
}

impl Among {
    const fn chosen(some: Chosen) -> Self {
        Self {
            alone: None,
            some: Some(some),
        }
    }

    /// Whether the document `docid` is one of them.
    fn has(&self, docid: u32) -> bool {
        let (alone, some) = (self.alone.as_ref(), self.some.as_ref());
        alone.is_none_or(|alone| alone.documents.contains(&docid))
            && some.is_none_or(|some| some.documents.contains(docid))
    }

    /// Whether the passage `docid` is of one of them.
    fn has_passage(&self, docid: u32) -> bool {
        let (alone, some) = (self.alone.as_ref(), self.some.as_ref());
        alone.is_none_or(|alone| alone.passages.contains(&docid))
            && some.is_none_or(|some| some.passages.contains(docid))
    }
}

/// A part, what was deleted from it since it was written, and the file it is
/// in, when it is in one.
#[derive(Debug, Clone)]
pub(super) struct Held {
    part: Arc<Part>,
    gone: Arc<Gone>,
    file: Option<FileId>,
}

impl Held {
    pub(super) fn new(part: Part) -> Self {
        let gone = Gone {
            documents: part.all_documents(),
            passages: DeletedDocs::new(),
        };
        Self {
            part: Arc::new(part),
            gone: Arc::new(gone),
            file: None,
        }
    }

    /// The part in the file `file`, less the documents in `deleted`.
    pub(super) fn filed(part: Part, (file, deleted): Listed) -> Self {
        let count = part.document_count();
        let documents = deleted.iter().flat_map(|run| run.start..run.end.min(count));
        let filed = Self {
            file: Some(file),
            ..Self::new(part)
        };
        filed.less(documents)
    }

    /// What a save lists of it; `None` while it is in memory alone.
    pub(super) fn listed(&self) -> Option<Listed> {
        Some((self.file?, runs(self.gone.documents.deleted())))
    }

    pub(super) const fn is_filed(&self) -> bool {
        self.file.is_some()
    }

    pub(super) fn passage(&self, docid: u32) -> Passage<'_> {
        self.part.passage(docid)
    }

    /// The passages of the document `docid`.
    pub(super) fn passages_of(&self, docid: u32) -> Range<u32> {
        self.part.passages_of(docid)
    }

    /// The passages of the document `docid`, each by itself.
    fn passages(&self, docid: u32) -> impl Iterator<Item = Passage<'_>> {
        self.passages_of(docid).map(|passage| self.passage(passage))
    }

    /// The key of the document that the passage `docid` is of.
    pub(super) fn key_of(&self, docid: u32) -> Result<Vec<u8>, IndexError> {
        let keys = self.part.keys_of(&[self.part.holder_of(docid)])?;
        Ok(keys.first().ok_or(DecodeError::Invalid)?.to_vec())
    }

    /// The passages of the document that the passage `docid` is of.
    pub(super) fn beside(&self, docid: u32) -> Range<u32> {
        self.passages_of(self.part.holder_of(docid))
    }

    /// Whether `other` holds the same part, whatever was deleted from each.
    fn is_of(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.part, &other.part)
    }

    /// The words of its live passages.
    fn words(&self) -> View<'_, Section> {
        self.part.words(&self.gone.passages)
    }

    /// The words of its live passages, to choose from in a search `among` its
    /// documents.
    pub(super) fn words_among(&self, among: Option<&Among>) -> View<'_, Section> {
        let alone = among.and_then(|among| among.alone.as_ref());
        let words = self.words();
        alone.map_or(words, |alone| words.within(&alone.passages))
    }

    /// The words of its live documents, or of those `among` them. The deleted
    /// ones leave no trace: two indexes of the same texts answer the same,
    /// whatever was deleted from each and however they merged since.
    pub(super) fn documents_among<'a>(&'a self, among: Option<&'a Among>) -> View<'a, Section> {
        let live = self.part.documents(&self.gone.documents);
        let alone = among.and_then(|among| among.alone.as_ref());
        let live = alone.map_or(live, |alone| live.within(&alone.documents));
        let some = among.and_then(|among| among.some.as_ref());
        some.map_or(live, |some| live.hiding(&some.documents))
    }

    /// The documents whose keys lie in `span`, alone.
    pub(super) fn alone(&self, span: &Span) -> Result<Among, CorruptSegment> {
        let documents = self.part.documents_in(span)?;
        let of = |docid| self.passages_of(docid);
        let first = documents.clone().next().map_or(0, |first| of(first).start);
        let end = documents.clone().last().map_or(first, |last| of(last).end);
        Ok(Among {
            alone: Some(Stretch {
                documents,
                passages: first..end,
            }),
            some: None,
        })
    }

    /// Only those of `among`, or of all, that are `documents`, which are live.
    pub(super) fn only(&self, documents: Docids, among: Option<Among>) -> Among {
        let mut passages = Docids::none(self.part.count());
        for docid in documents.iter().flat_map(|docid| self.passages_of(docid)) {
            passages.insert(docid);
        }
        Among {
            alone: among.and_then(|among| among.alone),
            some: Some(Chosen {
                documents,
                passages,
            }),
        }
    }

    /// [`Self::documents_among`], as if there were no documents but those
    /// `counted`: no other is told of, nor counted for how rare a word is.
    pub(super) fn documents_counting<'a>(
        &'a self,
        among: Option<&'a Among>,
        counted: Option<&'a Among>,
    ) -> View<'a, Section> {
        let documents = self.documents_among(among);
        let alone = counted.and_then(|counted| counted.alone.as_ref());
        let documents = alone.map_or(documents, |alone| documents.within(&alone.documents));
        let some = counted.and_then(|counted| counted.some.as_ref());
        some.map_or(documents, |some| documents.without(&some.documents))
    }

    /// The live documents `filter` holds of.
    pub(super) fn matching(&self, filter: &Filter) -> Result<Among, IndexError> {
        let passages = self.part.matching(filter)?;
        let passages = passages.without(&runs(&self.gone.passages));
        let mut documents = Docids::none(self.part.document_count());
        for docid in self.live_documents() {
            if passages.contains(self.passages_of(docid).start) {
                documents.insert(docid);
            }
        }
        Ok(Among::chosen(Chosen {
            documents,
            passages,
        }))
    }

    /// The live documents at `keys`.
    pub(super) fn at(&self, keys: &BTreeSet<&[u8]>) -> Result<Among, IndexError> {
        self.at_among(keys, None)
    }

    /// Those of them that `filter` holds of.
    pub(super) fn at_matching(
        &self,
        keys: &BTreeSet<&[u8]>,
        filter: &Filter,
    ) -> Result<Among, IndexError> {
        self.at_among(keys, Some(&self.matching(filter)?))
    }

    /// Each live document at `keys`, or those `among` them, and its passages.
    pub(super) fn passages_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
        among: Option<&Among>,
    ) -> Result<impl Iterator<Item = (&'k [u8], Range<u32>)>, IndexError> {
        let documents = self.part.documents_at(keys)?.into_iter();
        let is_one = move |docid| among.is_none_or(|among| among.has(docid));
        let live = documents.filter(move |(_, docid)| self.is_live(*docid) && is_one(*docid));
        Ok(live.map(|(key, docid)| (key, self.passages_of(docid))))
    }

    /// The live documents at `keys`, or those `among` them.
    fn at_among(&self, keys: &BTreeSet<&[u8]>, among: Option<&Among>) -> Result<Among, IndexError> {
        let mut documents = Docids::none(self.part.document_count());
        for (_, docid) in self.part.documents_at(keys)? {
            if self.is_live(docid) && among.is_none_or(|among| among.has(docid)) {
                documents.insert(docid);
            }
        }
        Ok(self.only(documents, None))
    }

    /// The first passage of each of its live documents, or of those `among`
    /// them.
    pub(super) fn firsts(&self, among: Option<&Among>) -> Docids {
        let is_wanted =
            |docid: &u32| self.is_live(*docid) && among.is_none_or(|among| among.has(*docid));
        self.firsts_of((0..self.part.document_count()).filter(is_wanted))
    }

    /// The first passage of each of `documents`.
    pub(super) fn firsts_of(&self, documents: impl Iterator<Item = u32>) -> Docids {
        let mut firsts = Docids::none(self.part.count());
        for docid in documents {
            firsts.insert(self.passages_of(docid).start);
        }
        firsts
    }

    /// The document that the passage `docid` is of, and its key.
    pub(super) fn document_of(&self, docid: u32) -> Result<(u32, Vec<u8>), IndexError> {
        Ok((self.part.holder_of(docid), self.key_of(docid)?))
    }

    /// See [`Part::walk`].
    pub(super) fn walk<'a>(
        held: impl Iterator<Item = (&'a Self, &'a Docids)>,
        span: &'a TermSpan,
        way: Way,
    ) -> Walk<'a> {
        Part::walk(held.map(|(held, among)| (&*held.part, among)), span, way)
    }

    /// How many of its passages are live and how many deleted.
    pub(super) fn fill(&self) -> Fill {
        let deleted = self.gone.passages.len();
        let size = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
        Fill::new(
            size(self.part.count().saturating_sub(deleted)),
            size(deleted),
        )
    }

    /// The docids of its live documents, in order.
    fn live_documents(&self) -> impl Iterator<Item = u32> {
        (0..self.part.document_count()).filter(|&docid| self.is_live(docid))
    }

    /// Whether the document `docid` is live.
    fn is_live(&self, docid: u32) -> bool {
        !self.gone.documents.deleted().is_deleted(docid)
    }

    /// The live documents at `keys` it holds, each with the hash of its value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], Hash)>, IndexError> {
        let values = self.part.values_at(keys)?.into_iter();
        Ok(values
            .filter(|&(_, docid, _)| self.is_live(docid))
            .map(|(key, _, value)| (key, value))
            .collect())
    }

    /// The passages of the live documents at `keys`, as they were cut.
    pub(super) fn cut_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Vec<Kept>, IndexError> {
        let mut cut = Vec::new();
        for (key, document) in self.part.documents_at(keys)? {
            if !self.is_live(document) {
                continue;
            }
            for (number, docid) in (0..).zip(self.passages_of(document)) {
                let passage = self.passage(docid);
                let vector = passage.vector()?.map(Cow::into_owned);
                cut.push(((key.to_vec(), number), passage.record()?, vector));
            }
        }
        Ok(cut)
    }

    /// Whether its embeddings are as long as `vector`.
    pub(super) fn takes(&self, vector: &[f32]) -> bool {
        self.part.takes(vector)
    }

    /// The docid and the code of the embedding of each of its live passages
    /// that has one, or of each of those `among` them.
    pub(super) fn codes_among<'a>(
        &'a self,
        among: Option<&'a Among>,
    ) -> impl Iterator<Item = ((u32, f32), U4Row<'a>)> {
        let live = |docid| !self.gone.passages.is_deleted(docid);
        self.part.codes().filter(move |&((docid, _), _)| {
            live(docid) && among.is_none_or(|among| among.has_passage(docid))
        })
    }

    /// The keys of the documents of its first `most` live passages that are
    /// not embedded.
    pub(super) fn unembedded(&self, most: usize) -> Result<BTreeSet<Vec<u8>>, CorruptSegment> {
        let mut documents: Vec<u32> = self
            .live_documents()
            .flat_map(|document| {
                self.passages_of(document)
                    .map(move |docid| (document, docid))
            })
            .filter(|&(_, docid)| self.passage(docid).awaits_embedding())
            .map(|(document, _)| document)
            .take(most)
            .collect();
        documents.dedup();
        let keys = self.part.keys_of(&documents)?;
        Ok(keys.iter().map(|key| key.to_vec()).collect())
    }

    /// The key and docid of each of its live documents, in order.
    pub(super) fn documents(&self) -> Result<Vec<(Key, u32)>, CorruptSegment> {
        let docids: Vec<u32> = self.live_documents().collect();
        let keys = self.part.keys_of(&docids)?;
        Ok(keys.into_iter().zip(docids).collect())
    }

    /// It without the documents at `keys`.
    pub(super) fn without(&self, keys: &BTreeSet<&[u8]>) -> Result<Self, IndexError> {
        let documents = self.part.documents_at(keys)?;
        Ok(self.less(documents.into_iter().map(|(_, docid)| docid)))
    }

    /// It with the documents `docids` deleted too.
    fn less(&self, docids: impl IntoIterator<Item = u32>) -> Self {
        let mut gone = Arc::clone(&self.gone);
        for docid in docids {
            let gone = Arc::make_mut(&mut gone);
            self.part.delete(&mut gone.documents, docid);
            for passage in self.passages_of(docid) {
                gone.passages.insert(passage);
            }
        }
        Self {
            gone,
            ..self.clone()
        }
    }
}

/// The runs of docids in `deleted`.
fn runs(deleted: &DeletedDocs) -> Vec<Range<u32>> {
    let mut runs = Vec::new();
    let mut next = Some(0);
    while let Some((at, live)) = next.and_then(|at| Some((at, deleted.live_run(at)?))) {
        if at < *live.start() {
            runs.push(at..*live.start());
        }
        next = live.end().checked_add(1);
    }
    runs
}

/// Several parts written as one, to take their place in the index.
#[derive(Debug)]
pub(super) struct Merged {
    inputs: Vec<Held>,
    /// The part written, and the input and docid each of its documents came
    /// from; `None` when the inputs had no live document.
    output: Option<(Held, Vec<(usize, u32)>)>,
}

impl Merged {
    /// The live documents of `inputs` as one part, in a file of `folder` if
    /// given, or else in memory.
    pub(super) fn of(inputs: Vec<Held>, folder: Option<&Folder>) -> Result<Self, IndexError> {
        let mut from: Vec<(Key, (usize, u32))> = Vec::new();
        for (input, held) in inputs.iter().enumerate() {
            let live = held.documents()?.into_iter();
            from.extend(live.map(|(key, docid)| (key, (input, docid))));
        }
        if from.is_empty() {
            return Ok(Self {
                inputs,
                output: None,
            });
        }
        // The merged segments number documents, and their passages, in the
        // keys' order.
        from.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let origins: Vec<(usize, u32)> = from.into_iter().map(|(_, origin)| origin).collect();
        let documents: Vec<Vec<Passage<'_>>> = origins
            .iter()
            .filter_map(|&(input, docid)| Some(inputs.get(input)?.passages(docid).collect()))
            .collect();
        let words: Vec<View<'_, Section>> = inputs.iter().map(Held::words).collect();
        let whole = inputs.iter().map(|held| held.documents_among(None));
        let whole: Vec<View<'_, Section>> = whole.collect();
        let (words, whole) = (merge(&words)?, merge(&whole)?);
        let write = |out: &mut dyn Write| Part::write(out, (&words, &whole), &documents);
        let output = if let Some(folder) = folder {
            let (part, file) = folder.put(write)?;
            Held::filed(part, (file, Vec::new()))
        } else {
            let mut image = Vec::new();
            write(&mut image)?;
            Held::new(Part::open(Stored::Memory(image))?)
        };
        Ok(Self {
            inputs,
            output: Some((output, origins)),
        })
    }

    /// `parts` with the merged one in place of those it was made of, less
    /// the documents deleted from them since.
    pub(super) fn replace(self, parts: &[Held]) -> Vec<Held> {
        let now: Vec<Option<&Held>> = self
            .inputs
            .iter()
            .map(|input| parts.iter().find(|held| held.is_of(input)))
            .collect();
        let mut kept: Vec<Held> = parts
            .iter()
            .filter(|held| self.inputs.iter().all(|input| !held.is_of(input)))
            .cloned()
            .collect();
        if let Some((merged, origins)) = self.output {
            let gone = (0..).zip(origins).filter_map(|(docid, (input, was))| {
                let held = now.get(input).copied().flatten()?;
                (!held.is_live(was)).then_some(docid)
            });
            kept.push(merged.less(gone));
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use blake3::Hash;

    use super::Held;
    use crate::facts::Facts;
    use crate::index::part::{Cut, Part};

    #[test]
    fn deleted_documents_are_told_as_runs() {
        let mut documents = Cut::default();
        for n in 0..8 {
            let value = (Hash::from_bytes([n; 32]), Facts::default());
            let passages = vec!["ship".to_owned(); 2];
            documents.add(&[n], &value, (String::new(), passages));
        }
        let held = Held::new(Part::of(documents).unwrap().unwrap());
        let gone = |of: &Held| [of.gone.documents.deleted(), &of.gone.passages].map(super::runs);
        assert_eq!(gone(&held), [vec![], vec![]]);
        let some = gone(&held.less([0, 1, 4, 7]));
        assert_eq!(some[0], [0..2, 4..5, 7..8]);
        assert_eq!(some[1], [0..4, 8..10, 14..16], "with all their passages");
        let [all, _] = gone(&held.less(0..8));
        assert!(matches!(&*all, [run] if *run == (0..8)), "{all:?}");
    }
}
