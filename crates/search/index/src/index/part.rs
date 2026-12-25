//! A part of the index: passages written together and never changed.

mod image;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{
    CorruptSegment, DeletedDocs, Document, FieldId, FieldSpec, Schema, Segment, SegmentWriter, View,
};
use oleaph_codec::DecodeError;

use super::dense::Dense;
use super::error::IndexError;
use super::key;
use super::stored::{Section, Stored};
use crate::analyze::{ANALYZER, terms};
use image::Layout;
pub(super) use image::Record;

/// The one field a passage has: its words.
pub(super) const TEXT: FieldId = FieldId::new(0);

/// A document cut into passages, each with its embedding when the index
/// makes them.
#[derive(Debug)]
pub(super) struct Cut {
    /// Each passage's key and what is kept of it.
    passages: Vec<(Vec<u8>, Record, Vec<u8>)>,
}

impl Cut {
    /// The document at `key`, whose value hashes to `value` and whose text
    /// is `passages`.
    pub(super) fn new(
        key: &[u8],
        value: Hash,
        passages: Vec<(String, Option<Dense>)>,
    ) -> Result<Self, IndexError> {
        let count = u16::try_from(passages.len()).map_err(|_| IndexError::TooManyPassages)?;
        let passages = (0..count)
            .zip(passages)
            .map(|(number, (text, dense))| {
                let (row, late) = dense.map_or_else(Default::default, Dense::into_parts);
                let record = Record::new(text, late, (count, value));
                (key::passage(key, number), record, row)
            })
            .collect();
        Ok(Self { passages })
    }
}

/// A document's key, the docid of its first passage in a part, and the hash
/// of its value.
type Valued<'k> = (&'k [u8], u32, Hash);

/// Immutable passages, each by its docid in the concorde segment of their
/// words. All of a document's passages are in one part.
///
/// The embeddings are in memory, for a search to compare each with its
/// query; the rest is read where the part is stored.
#[derive(Debug)]
pub(super) struct Part {
    words: Segment<Section>,
    records: Section,
    /// Where each record ends.
    ends: Vec<u64>,
    /// The passages' embeddings end to end, `vector` bytes each.
    vectors: Vec<u8>,
    vector: usize,
}

impl Part {
    /// A part of `documents`, in memory, or `None` when they have no
    /// passage.
    pub(super) fn of(documents: Vec<Cut>) -> Result<Option<Self>, IndexError> {
        let mut passages: Vec<(Vec<u8>, Record, Vec<u8>)> = documents
            .into_iter()
            .flat_map(|document| document.passages)
            .collect();
        if passages.is_empty() {
            return Ok(None);
        }
        // Docids follow the keys' order, and so must the rest.
        passages.sort_by(|a, b| a.0.cmp(&b.0));
        let mut writer = SegmentWriter::new(schema()?);
        for (key, record, _) in &passages {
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
            passages.iter().map(|(_, _, row)| row.as_slice()),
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
        let Range { start, end } = layout.vectors();
        let mut vectors = stored.split_off(start)?;
        let len = end.saturating_sub(start);
        vectors.truncate(usize::try_from(len).map_err(|_| DecodeError::Invalid)?);
        vectors.shrink_to_fit();
        let stored = Arc::new(stored);
        let words = Segment::open(Section::new(&stored, layout.words())?)?;
        if words.doc_count() != layout.count() || words.schema() != schema()? {
            return Err(DecodeError::Invalid.into());
        }
        Ok(Self {
            words,
            records: Section::new(&stored, layout.records())?,
            ends,
            vectors,
            vector: usize::try_from(layout.vector()).map_err(|_| DecodeError::Invalid)?,
        })
    }

    /// Writes to `out` the image of a part whose segment is `words` and whose
    /// passages are `passages`, by docid.
    pub(super) fn write<'a>(
        out: &mut dyn Write,
        words: &[u8],
        passages: impl Iterator<Item = Passage<'a>> + Clone,
    ) -> Result<(), IndexError> {
        image::write(
            out,
            words,
            passages
                .clone()
                .map(|passage| passage.part.encoded(passage.docid)),
            passages.filter_map(Passage::vector),
        )
    }

    /// Its words, less the passages in `deleted`.
    pub(super) fn words<'a>(&'a self, deleted: &'a DeletedDocs) -> View<'a, Section> {
        View::new(&self.words, deleted)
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

    fn vector(&self, docid: u32) -> Option<&[u8]> {
        let start = usize::try_from(docid).ok()?.checked_mul(self.vector)?;
        self.vectors
            .get(start..start.checked_add(self.vector)?)
            .filter(|vector| !vector.is_empty())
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

    /// Its embedding, as little-endian `f32`s, when the index embeds.
    pub(super) fn vector(self) -> Option<&'a [u8]> {
        self.part.vector(self.docid)
    }
}

fn schema() -> Result<Schema, IndexError> {
    Schema::new([FieldSpec::new(TEXT, ANALYZER)]).map_err(IndexError::Schema)
}
