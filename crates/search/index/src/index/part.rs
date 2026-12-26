//! A part of the index: passages written together and never changed.

mod columns;
mod cut;
mod image;
mod vectors;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{
    CorruptSegment, Deletions, Document, FieldId, FieldSpec, Schema, Segment, SegmentWriter, View,
};
use oleaph_codec::DecodeError;
use sextant_index::U4Row;

use super::docids::Docids;
use super::error::IndexError;
use super::key;
use super::stored::{Section, Stored};
use crate::analyze::{ANALYZER, terms};
use crate::filter::Filter;
use columns::{Columns, Merging};
pub(super) use cut::{Cut, Kept};
use image::Layout;
pub(super) use image::Record;
use vectors::{Vector, Vectors};

/// The one field a passage has: its words.
pub(super) const TEXT: FieldId = FieldId::new(0);

/// A document's key, the docid of its first passage in a part, and the hash
/// of its value.
type Valued<'k> = (&'k [u8], u32, Hash);

/// Immutable passages, each by its docid in the concorde segment of their
/// words. All of a document's passages are in one part.
///
/// Codes of the embeddings are in memory, for a search to compare each with
/// its query; the rest is read where the part is stored.
#[derive(Debug)]
pub(super) struct Part {
    words: Segment<Section>,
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
        let mut writer = SegmentWriter::new(schema()?);
        let mut facts: BTreeMap<Vec<u8>, Vec<u32>> = BTreeMap::new();
        for (docid, (key, record, _)) in (0..).zip(&passages) {
            for term in record.facts().terms() {
                facts.entry(term.to_vec()).or_default().push(docid);
            }
            let mut document = Document::new(key.clone());
            document.add(TEXT, terms(record.text()));
            writer.add(document)?;
        }
        let mut bytes = Vec::new();
        image::write(
            &mut bytes,
            &writer.finish()?,
            passages
                .iter()
                .map(|(_, record, _)| Ok(Cow::Owned(record.encode()?))),
            facts.into_iter().map(Ok),
            (0..)
                .zip(&passages)
                .filter_map(|(docid, (_, _, row))| Some(Ok((docid, Vector::coded(row.as_ref()?))))),
        )?;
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
        let dense = stored
            .read(layout.dense())?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|docid| u32::from_le_bytes(*docid))
            .collect();
        let Range { start, end } = layout.codes();
        let mut codes = stored.split_off(start)?;
        let len = end.saturating_sub(start);
        codes.truncate(usize::try_from(len).map_err(|_| DecodeError::Invalid)?);
        codes.shrink_to_fit();
        let stored = Arc::new(stored);
        let words = Segment::open(Section::new(&stored, layout.words())?)?;
        if words.doc_count() != layout.count() || words.schema() != schema()? {
            return Err(DecodeError::Invalid.into());
        }
        let vector = usize::try_from(layout.vector()).map_err(|_| DecodeError::Invalid)?;
        let rows = Section::new(&stored, layout.vectors())?;
        Ok(Self {
            words,
            records: Section::new(&stored, layout.records())?,
            ends,
            columns: Columns::open(Section::new(&stored, layout.columns())?, layout.count())?,
            vectors: Vectors::new(dense, codes, (rows, vector)),
        })
    }

    /// Writes to `out` the image of a part whose segment is `words` and whose
    /// passages are `passages`, by docid.
    pub(super) fn write<'a>(
        out: &mut dyn Write,
        words: &[u8],
        passages: impl Iterator<Item = Passage<'a>> + Clone,
    ) -> Result<(), IndexError> {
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
            words,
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

    /// Its words, less the passages in `deleted`.
    pub(super) fn words<'a>(&'a self, deleted: &'a dyn Deletions) -> View<'a, Section> {
        View::new(&self.words, deleted)
    }

    /// The passages whose documents `filter` holds of.
    pub(super) fn matching(&self, filter: &Filter) -> Result<Docids, IndexError> {
        self.columns.matching(filter.test())
    }

    /// How many passages it holds.
    pub(super) const fn count(&self) -> u32 {
        self.words.doc_count()
    }

    /// Each document at `keys` it holds, with the docid of its first passage
    /// and the hash of its value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<Valued<'k>>, IndexError> {
        self.documents_at(keys)?
            .into_iter()
            .map(|(key, docid)| Ok((key, docid, self.passage(docid).record()?.value())))
            .collect()
    }

    /// The docid of the first passage of each document at `keys` it holds.
    fn documents_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], u32)>, CorruptSegment> {
        // In order, as the keys they start with are.
        let first: Vec<Vec<u8>> = keys.iter().map(|key| key::passage(key, 0)).collect();
        let docids = self.words.docids_of(&first)?;
        Ok(keys
            .iter()
            .zip(docids)
            .filter_map(|(&key, docid)| Some((key, docid?)))
            .collect())
    }

    /// The docids of every passage of the documents at `keys` it holds.
    pub(super) fn passages_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Vec<u32>, IndexError> {
        let mut docids = Vec::new();
        let mut later: Vec<Vec<u8>> = Vec::new();
        for (document, docid) in self.documents_at(keys)? {
            docids.push(docid);
            let count = self.passage(docid).record()?.count();
            later.extend((1..count).map(|number| key::passage(document, number)));
        }
        later.sort_unstable();
        docids.extend(self.words.docids_of(&later)?.into_iter().flatten());
        Ok(docids)
    }

    pub(super) const fn passage(&self, docid: u32) -> Passage<'_> {
        Passage { part: self, docid }
    }

    /// The docid and the code of the embedding of each embedded passage, in
    /// order.
    pub(super) fn codes(&self) -> impl Iterator<Item = (u32, U4Row<'_>)> {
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

    pub(super) fn is_embedded(self) -> bool {
        self.part.vectors.holds(self.docid)
    }

    /// Its embedding, as little-endian `f32`s, once it is embedded.
    pub(super) fn vector(self) -> Result<Option<Cow<'a, [u8]>>, IndexError> {
        Ok(self.part.vectors.of(self.docid)?.map(Vector::into_row))
    }
}

fn schema() -> Result<Schema, IndexError> {
    Schema::new([FieldSpec::new(TEXT, ANALYZER)]).map_err(IndexError::Schema)
}

#[cfg(test)]
mod tests {
    use concorde_segment::{Document, SegmentWriter};

    use super::{Cow, Part, Stored, image, schema};

    /// An image of `records` passages whose segment holds one.
    fn image_of(records: usize) -> Vec<u8> {
        let mut words = SegmentWriter::new(schema().unwrap());
        words.add(Document::new(*b"key")).unwrap();
        let words = words.finish().unwrap();
        let records = std::iter::repeat_n((), records).map(|()| Ok(Cow::Borrowed(&b""[..])));
        let mut bytes = Vec::new();
        image::write(
            &mut bytes,
            &words,
            records,
            std::iter::empty(),
            std::iter::empty(),
        )
        .unwrap();
        bytes
    }

    #[test]
    fn a_part_has_a_record_for_each_passage_of_its_segment() {
        assert!(Part::open(Stored::Memory(image_of(1))).is_ok());
        for records in [0, 2] {
            let part = Part::open(Stored::Memory(image_of(records)));
            assert!(part.is_err_and(|error| error.is_damage()), "{records}");
        }
    }
}
