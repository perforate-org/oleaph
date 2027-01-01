//! A part of the index: passages written together and never changed.

mod columns;
mod cut;
mod image;
pub(super) mod measure;
mod runs;
mod vectors;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::ops::{Bound, Range, RangeFrom};
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{
    Analyzer, CorruptSegment, Deletions, Document, FieldId, FieldSpec, Frequencies, Key,
    LengthNorms, LiveDocs, Schema, Segment, SegmentWriter, View,
};
use oleaph_codec::DecodeError;
use oleaph_storage::Span;
use oleaph_terms::{READING, Unit, units};
use sextant_index::U4Row;

use super::docids::Docids;
use super::error::IndexError;
use super::key;
use super::stored::{Section, Stored};
use crate::facts::{TermSpan, Way};
use crate::filter::Filter;
use columns::{Columns, Merging};
pub(super) use columns::{Walk, is_in};
pub(super) use cut::{Cut, Kept};
pub(super) use image::Record;
use image::{Layout, Segments};
use runs::Runs;
use vectors::{Vector, Vectors};

/// How the texts of its segments were read.
const ANALYZER: Analyzer = Analyzer::new(1, READING);

/// The stems of a text: of a passage in the segment of those, of all its
/// document's in the segment of documents.
pub(super) const STEMS: FieldId = FieldId::new(0);
/// The stems of what a document is called.
pub(super) const TITLE: FieldId = FieldId::new(1);
/// The words of a document as it has them, to look up those like one: no
/// document is scored by them.
pub(super) const SURFACES: FieldId = FieldId::new(2);

/// A document's key, its docid in a part, and the hash of its value.
type Valued<'k> = (&'k [u8], u32, Hash);

/// Immutable passages, each by its docid in the concorde segment of their
/// words, and the documents they are of, each by its docid in a segment of
/// its own. All of a document's passages are in one part, one after another.
///
/// Codes of the embeddings are in memory, for a search to compare each with
/// its query; the rest is read where the part is stored.
#[derive(Debug)]
pub(super) struct Part {
    words: Segment<Section>,
    documents: Segment<Section>,
    runs: Runs,
    records: Section,
    /// Where each record ends.
    ends: Vec<u64>,
    /// The passages' facts by value.
    columns: Columns,
    vectors: Vectors,
}

impl Part {
    /// A part of `documents`, in memory, or `None` when they have no
    /// passage.
    pub(super) fn of(documents: Cut) -> Result<Option<Self>, IndexError> {
        // Docids follow the keys' order, and so must the rest.
        let passages = documents.into_passages();
        if passages.is_empty() {
            return Ok(None);
        }
        let mut writing = Writing::new()?;
        for of_one in passages.chunk_by(|((a, _), ..), ((b, _), ..)| a == b) {
            writing.add(of_one)?;
        }
        let bytes = writing.finish(&passages)?;
        Self::open(Stored::Memory(bytes)).map(Some)
    }

    /// The part whose image is `stored`.
    pub(super) fn open(mut stored: Stored) -> Result<Self, IndexError> {
        let layout = Layout::read(&stored)?;
        let ends = stored
            .read(layout.ends())?
            .as_chunks::<8>()
            .0
            .iter()
            .map(|end| u64::from_le_bytes(*end))
            .collect();
        let docids = |range| -> Result<Vec<u32>, IndexError> {
            let bytes = stored.read(range)?;
            let docids = bytes.as_chunks::<4>().0.iter();
            Ok(docids.map(|docid| u32::from_le_bytes(*docid)).collect())
        };
        let dense = docids(layout.dense())?;
        let squares = stored.read(layout.squares())?;
        let squares = squares.as_chunks::<4>().0.iter();
        let squares = squares.map(|square| f32::from_le_bytes(*square)).collect();
        let runs = Runs::new(docids(layout.starts())?, layout.count());
        let runs = runs.ok_or(DecodeError::Invalid)?;
        let Range { start, end } = layout.codes();
        let mut codes = stored.split_off(start)?;
        let len = end.saturating_sub(start);
        codes.truncate(usize::try_from(len).map_err(|_| DecodeError::Invalid)?);
        codes.shrink_to_fit();
        let stored = Arc::new(stored);
        let words = Segment::open(Section::new(&stored, layout.words())?)?;
        let documents = Segment::open(Section::new(&stored, layout.whole())?)?;
        let counted = usize::try_from(documents.doc_count());
        if words.doc_count() != layout.count()
            || counted != Ok(runs.starts().len())
            || words.schema() != passage_schema()?
            || documents.schema() != document_schema()?
        {
            return Err(DecodeError::Invalid.into());
        }
        let vector = usize::try_from(layout.vector()).map_err(|_| DecodeError::Invalid)?;
        let rows = Section::new(&stored, layout.vectors())?;
        Ok(Self {
            words,
            documents,
            runs,
            records: Section::new(&stored, layout.records())?,
            ends,
            columns: Columns::open(Section::new(&stored, layout.columns())?, layout.count())?,
            vectors: Vectors::new(dense, (codes, squares), (rows, vector)),
        })
    }

    /// Writes to `out` the image of a part of `documents`, each its passages,
    /// by docid. `words` is the segment of the passages and `whole` that of
    /// the documents.
    pub(super) fn write(
        out: &mut dyn Write,
        (words, whole): (&[u8], &[u8]),
        documents: &[Vec<Passage<'_>>],
    ) -> Result<(), IndexError> {
        let mut starts = Vec::with_capacity(documents.len());
        let mut count = 0_usize;
        for passages in documents {
            starts.push(u32::try_from(count).map_err(io::Error::other)?);
            count = count.saturating_add(passages.len());
        }
        let passages = documents.iter().flatten().copied();
        let segments = Segments::new(words, whole, &starts);
        // The few parts they come from, and each one's place among those.
        let mut parts: Vec<&Self> = Vec::new();
        let mut origins = Vec::new();
        for Passage { part, docid } in passages.clone() {
            let place = parts.iter().position(|each| std::ptr::eq(*each, part));
            let place = place.unwrap_or_else(|| {
                parts.push(part);
                parts.len().saturating_sub(1)
            });
            origins.push((place, docid));
        }
        let columns: Vec<&Columns> = parts.iter().map(|part| &part.columns).collect();
        image::write(
            out,
            segments,
            passages
                .clone()
                .map(|passage| passage.part.encoded(passage.docid)),
            Merging::new(&columns, &origins),
            (0..).zip(passages).filter_map(|(docid, passage)| {
                let vector = passage.part.vectors.of(passage.docid).transpose()?;
                Some(vector.map(|vector| (docid, vector)))
            }),
        )
    }

    /// The words of its passages, less those in `deleted`.
    pub(super) fn words<'a>(&'a self, deleted: &'a dyn Deletions) -> View<'a, Section> {
        View::new(&self.words, deleted)
    }

    /// The passages whose documents `filter` holds of.
    pub(super) fn matching(&self, filter: &Filter) -> Result<Docids, IndexError> {
        self.columns.matching(filter.test())
    }

    /// The terms in `span` that the passages beside each of `parts` have as
    /// facts, the way `way` goes.
    pub(super) fn walk<'a>(
        parts: impl Iterator<Item = (&'a Self, &'a Docids)>,
        span: &'a TermSpan,
        way: Way,
    ) -> Walk<'a> {
        Walk::new(parts.map(|(part, among)| (&part.columns, among)), span, way)
    }

    /// How many passages it holds.
    pub(super) const fn count(&self) -> u32 {
        self.words.doc_count()
    }

    /// The words of its `live` documents, as if there were no others.
    pub(super) const fn documents<'a>(&'a self, live: &'a LiveDocs) -> View<'a, Section> {
        View::of_live(&self.documents, live)
    }

    /// Its documents, all of them live.
    pub(super) fn all_documents(&self) -> LiveDocs {
        LiveDocs::all_of(&self.documents)
    }

    /// Takes the document `docid` from `live`, its live ones.
    pub(super) fn delete(&self, live: &mut LiveDocs, docid: u32) {
        live.delete(&self.documents, docid);
    }

    /// How many documents its passages are of.
    pub(super) const fn document_count(&self) -> u32 {
        self.documents.doc_count()
    }

    /// The passages of the document `docid`.
    pub(super) fn passages_of(&self, docid: u32) -> Range<u32> {
        self.runs.of(docid)
    }

    /// The document that the passage `docid` is of.
    pub(super) fn holder_of(&self, docid: u32) -> u32 {
        self.runs.holder(docid)
    }

    /// The keys of the documents `docids`.
    pub(super) fn keys_of(&self, docids: &[u32]) -> Result<Vec<Key>, CorruptSegment> {
        self.documents.keys_of(docids)
    }

    /// Each document at `keys` it holds, by its docid, with the hash of its
    /// value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<Valued<'k>>, IndexError> {
        self.documents_at(keys)?
            .into_iter()
            .map(|(key, docid)| {
                let first = self.passage(self.passages_of(docid).start);
                Ok((key, docid, first.record()?.value()))
            })
            .collect()
    }

    /// The docids of the documents whose keys lie in `span`: they follow one
    /// another.
    pub(super) fn documents_in(&self, span: &Span) -> Result<Range<u32>, CorruptSegment> {
        let end = match span.end().bound() {
            Bound::Excluded(end) | Bound::Included(end) => Some(end),
            Bound::Unbounded => None,
        };
        self.documents.docids_between(span.start(), end)
    }

    /// The docid of each document at `keys` it holds.
    pub(super) fn documents_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], u32)>, CorruptSegment> {
        let sorted: Vec<&[u8]> = keys.iter().copied().collect();
        let docids = self.documents.docids_of(&sorted)?;
        Ok(keys
            .iter()
            .zip(docids)
            .filter_map(|(&key, docid)| Some((key, docid?)))
            .collect())
    }

    pub(super) const fn passage(&self, docid: u32) -> Passage<'_> {
        Passage { part: self, docid }
    }

    /// Whether its embeddings, if there are any, are as long as `vector`.
    pub(super) fn takes(&self, vector: &[f32]) -> bool {
        self.vectors.takes(vector)
    }

    /// The docid of each embedded passage and the square of how long its
    /// embedding is, and the code of that, in order.
    pub(super) fn codes(&self) -> impl Iterator<Item = ((u32, f32), U4Row<'_>)> {
        self.vectors.codes()
    }

    fn encoded(&self, docid: u32) -> Result<Cow<'_, [u8]>, IndexError> {
        let at = usize::try_from(docid).map_err(|_| DecodeError::Invalid)?;
        let end = *self.ends.get(at).ok_or(DecodeError::Invalid)?;
        let start = at
            .checked_sub(1)
            .and_then(|before| self.ends.get(before))
            .copied()
            .unwrap_or(0);
        Ok(self.records.slice(start..end)?)
    }
}

/// The words and facts of documents, as they are written.
struct Writing {
    words: SegmentWriter,
    whole: SegmentWriter,
    /// The docid of each document's first passage.
    starts: Vec<u32>,
    facts: BTreeMap<Vec<u8>, Vec<u32>>,
    /// The docids of the passages to come.
    docids: RangeFrom<u32>,
}

impl Writing {
    fn new() -> Result<Self, IndexError> {
        Ok(Self {
            words: SegmentWriter::new(passage_schema()?),
            whole: SegmentWriter::new(document_schema()?),
            starts: Vec::new(),
            facts: BTreeMap::new(),
            docids: 0..,
        })
    }

    /// Adds the document that has `passages`.
    fn add(&mut self, passages: &[Kept]) -> Result<(), IndexError> {
        let Some(((key, _), ..)) = passages.first() else {
            return Ok(());
        };
        self.starts.push(self.docids.start);
        let mut document = Document::new(key.clone());
        for (((_, number), record, _), docid) in passages.iter().zip(self.docids.by_ref()) {
            for term in record.facts().terms() {
                let docids = self.facts.entry(term.to_vec()).or_default();
                docids.push(docid);
            }
            document.add(TITLE, units(record.title()).iter().map(Unit::stem));
            let units = units(record.text());
            document.add(SURFACES, units.iter().filter_map(Unit::surface));
            let stems: Vec<String> = units.iter().map(Unit::stem).collect();
            document.add(STEMS, &stems);
            let mut passage = Document::new(key::passage(key, *number));
            passage.add(STEMS, stems);
            self.words.add(passage)?;
        }
        self.whole.add(document)?;
        Ok(())
    }

    /// The image of the part of `passages`, which are those added.
    fn finish(self, passages: &[Kept]) -> Result<Vec<u8>, IndexError> {
        let mut bytes = Vec::new();
        image::write(
            &mut bytes,
            Segments::new(&self.words.finish()?, &self.whole.finish()?, &self.starts),
            passages
                .iter()
                .map(|(_, record, _)| Ok(Cow::Owned(record.encode()?))),
            self.facts.into_iter().map(|posted| Ok(posted.into())),
            (0..)
                .zip(passages)
                .filter_map(|(docid, (_, _, row))| Some(Ok((docid, Vector::coded(row.as_ref()?))))),
        )?;
        Ok(bytes)
    }
}

/// A passage of a part.
#[derive(Debug, Clone, Copy)]
pub(super) struct Passage<'a> {
    part: &'a Part,
    docid: u32,
}

impl<'a> Passage<'a> {
    pub(super) fn record(self) -> Result<Record, IndexError> {
        Ok(Record::decode(&self.part.encoded(self.docid)?)?)
    }

    /// Whether it is still to be embedded; one without words never is.
    pub(super) fn awaits_embedding(self) -> bool {
        let place = usize::try_from(self.docid).unwrap_or(usize::MAX);
        let length = self.part.words.norms(STEMS).get(place);
        length != Some(&0) && !self.part.vectors.holds(self.docid)
    }

    /// Its embedding, as little-endian `f32`s, once it is embedded.
    pub(super) fn vector(self) -> Result<Option<Cow<'a, [u8]>>, IndexError> {
        Ok(self.part.vectors.of(self.docid)?.map(Vector::into_row))
    }
}

/// What a segment of passages holds of each.
fn passage_schema() -> Result<Schema, IndexError> {
    Schema::new([FieldSpec::new(STEMS, ANALYZER)]).map_err(IndexError::Schema)
}

/// What a segment of documents holds of each.
fn document_schema() -> Result<Schema, IndexError> {
    Schema::new([
        FieldSpec::new(STEMS, ANALYZER),
        FieldSpec::new(TITLE, ANALYZER),
        FieldSpec::new(SURFACES, ANALYZER)
            .with_frequencies(Frequencies::Omitted)
            .with_norms(LengthNorms::Omitted),
    ])
    .map_err(IndexError::Schema)
}

#[cfg(test)]
mod tests {
    use concorde_segment::{Document, Schema, SegmentWriter};

    use super::{Cow, Part, Segments, Stored, document_schema, image, passage_schema};

    fn segment(schema: Schema, documents: u8) -> Vec<u8> {
        let mut writer = SegmentWriter::new(schema);
        for n in 0..documents {
            writer.add(Document::new([n])).unwrap();
        }
        writer.finish().unwrap()
    }

    /// Whether an image of `records` passages, whose segments are `words`
    /// and `whole` and whose documents start at `starts`, is a part.
    fn is_part(records: usize, words: &[u8], whole: &[u8], starts: &[u32]) -> bool {
        let records = std::iter::repeat_n((), records).map(|()| Ok(Cow::Borrowed(&b""[..])));
        let mut bytes = Vec::new();
        let segments = Segments::new(words, whole, starts);
        let none = (std::iter::empty(), std::iter::empty());
        image::write(&mut bytes, segments, records, none.0, none.1).unwrap();
        match Part::open(Stored::Memory(bytes)) {
            Ok(_) => true,
            Err(error) => {
                assert!(error.is_damage(), "{error}");
                false
            }
        }
    }

    #[test]
    fn the_pieces_of_a_part_are_of_the_same_passages() {
        let words = |count| segment(passage_schema().unwrap(), count);
        let whole = |count| segment(document_schema().unwrap(), count);
        assert!(is_part(3, &words(3), &whole(2), &[0, 1]));
        assert!(!is_part(2, &words(3), &whole(2), &[0, 1]), "a record less");
        assert!(!is_part(4, &words(3), &whole(2), &[0, 1]), "one more");
        assert!(
            !is_part(3, &words(3), &whole(1), &[0, 1]),
            "a document less"
        );
        assert!(!is_part(3, &words(3), &whole(3), &[0, 1]), "one more");
        assert!(
            !is_part(3, &words(3), &whole(2), &[1, 2]),
            "whose is the first?"
        );
        assert!(
            !is_part(3, &whole(3), &whole(2), &[0, 1]),
            "not of passages"
        );
        assert!(
            !is_part(3, &words(3), &words(2), &[0, 1]),
            "not of documents"
        );
    }
}
