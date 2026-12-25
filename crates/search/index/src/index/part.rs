//! A part of the index: passages written together and never changed.

use std::collections::BTreeSet;
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{
    CorruptSegment, DeletedDocs, Deletions as _, Document, FieldId, FieldSpec, Key, Schema,
    Segment, SegmentWriter, View, merge,
};

use super::IndexError;
use super::dense::Dense;
use super::tiers::Fill;
use crate::analyze::{ANALYZER, terms};

/// The one field a passage has: its words.
pub(super) const TEXT: FieldId = FieldId::new(0);

/// A document cut into passages, each with its embedding when the index
/// makes them.
#[derive(Debug)]
pub(super) struct Cut {
    /// Each passage's key and row.
    passages: Vec<(Vec<u8>, Row)>,
}

impl Cut {
    /// The document at `key`, whose value hashes to `value` and whose text
    /// is `passages`.
    pub(super) fn new(
        key: &[u8],
        value: Hash,
        passages: Vec<(String, Option<Arc<Dense>>)>,
    ) -> Result<Self, IndexError> {
        let count = u16::try_from(passages.len()).map_err(|_| IndexError::TooManyPassages)?;
        let passages = (0..count)
            .zip(passages)
            .map(|(number, (text, dense))| {
                let row = Row {
                    text,
                    dense,
                    count,
                    value,
                };
                (passage_key(key, number), row)
            })
            .collect();
        Ok(Self { passages })
    }
}

/// Immutable passages: the words of each in a concorde segment, and its row,
/// both by the passage's docid in that segment. All of a document's
/// passages are in one part.
#[derive(Debug)]
pub(super) struct Part {
    words: Segment<Vec<u8>>,
    rows: Vec<Arc<Row>>,
}

/// What a part keeps of a passage beside its words.
#[derive(Debug)]
pub(super) struct Row {
    text: String,
    dense: Option<Arc<Dense>>,
    /// How many passages its document has.
    count: u16,
    /// The hash of its document's value.
    value: Hash,
}

impl Row {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) const fn dense(&self) -> Option<&Arc<Dense>> {
        self.dense.as_ref()
    }
}

impl Part {
    /// A part of `documents`, or `None` when they have no passage.
    pub(super) fn of(documents: Vec<Cut>) -> Result<Option<Self>, IndexError> {
        let mut passages: Vec<(Vec<u8>, Row)> = documents
            .into_iter()
            .flat_map(|document| document.passages)
            .collect();
        if passages.is_empty() {
            return Ok(None);
        }
        // Docids follow the keys' order, and so must the rows.
        passages.sort_by(|a, b| a.0.cmp(&b.0));
        let schema = Schema::new([FieldSpec::new(TEXT, ANALYZER)]).map_err(IndexError::Schema)?;
        let mut writer = SegmentWriter::new(schema);
        let mut rows = Vec::with_capacity(passages.len());
        for (key, row) in passages {
            let mut document = Document::new(key);
            document.add(TEXT, terms(&row.text));
            writer.add(document)?;
            rows.push(Arc::new(row));
        }
        Ok(Some(Self {
            words: Segment::open(writer.finish()?)?,
            rows,
        }))
    }

    /// The docid of the first passage of each document at `keys` it holds.
    fn documents_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], u32)>, CorruptSegment> {
        // In order, as the keys they start with are.
        let first: Vec<Vec<u8>> = keys.iter().map(|key| passage_key(key, 0)).collect();
        let docids = self.words.docids_of(&first)?;
        Ok(keys
            .iter()
            .zip(docids)
            .filter_map(|(&key, docid)| Some((key, docid?)))
            .collect())
    }

    /// The docids of every passage of the documents at `keys` it holds.
    fn passages_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Vec<u32>, CorruptSegment> {
        let mut docids = Vec::new();
        let mut later: Vec<Vec<u8>> = Vec::new();
        for (key, docid) in self.documents_at(keys)? {
            docids.push(docid);
            let count = self.row(docid).map_or(1, |row| row.count);
            later.extend((1..count).map(|number| passage_key(key, number)));
        }
        later.sort_unstable();
        docids.extend(self.words.docids_of(&later)?.into_iter().flatten());
        Ok(docids)
    }

    pub(super) fn key(&self, docid: u32) -> Result<Option<Key>, CorruptSegment> {
        self.words.key(docid)
    }

    pub(super) fn row(&self, docid: u32) -> Option<&Row> {
        self.shared_row(docid).map(|row| &**row)
    }

    fn shared_row(&self, docid: u32) -> Option<&Arc<Row>> {
        self.rows.get(usize::try_from(docid).ok()?)
    }
}

/// A part, and its passages deleted since it was written.
#[derive(Debug, Clone)]
pub(super) struct Held {
    part: Arc<Part>,
    deleted: Arc<DeletedDocs>,
}

impl Held {
    pub(super) fn new(part: Part) -> Self {
        Self {
            part: Arc::new(part),
            deleted: Arc::default(),
        }
    }

    pub(super) fn part(&self) -> &Part {
        &self.part
    }

    /// The part's words, less the deleted passages.
    pub(super) fn words(&self) -> View<'_, Vec<u8>> {
        View::new(&self.part.words, &*self.deleted)
    }

    /// How many of its passages are live and how many deleted.
    pub(super) fn fill(&self) -> Fill {
        let deleted = usize::try_from(self.deleted.len()).unwrap_or(usize::MAX);
        Fill::new(self.part.rows.len().saturating_sub(deleted), deleted)
    }

    /// The docids of its live passages, in order.
    pub(super) fn live(&self) -> impl Iterator<Item = u32> {
        (0..self.part.words.doc_count()).filter(|&docid| !self.deleted.is_deleted(docid))
    }

    /// The live documents at `keys` it holds, each with the hash of its value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], Hash)>, CorruptSegment> {
        Ok(self
            .part
            .documents_at(keys)?
            .into_iter()
            .filter(|&(_, docid)| !self.deleted.is_deleted(docid))
            .filter_map(|(key, docid)| Some((key, self.part.row(docid)?.value)))
            .collect())
    }

    /// The rows of the live passages of the documents at `keys`.
    pub(super) fn rows_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Vec<&Row>, CorruptSegment> {
        Ok(self
            .part
            .passages_at(keys)?
            .into_iter()
            .filter(|&docid| !self.deleted.is_deleted(docid))
            .filter_map(|docid| self.part.row(docid))
            .collect())
    }

    /// The keys of its live documents.
    pub(super) fn documents(&self) -> Result<Vec<Vec<u8>>, CorruptSegment> {
        let docids: Vec<u32> = self.live().collect();
        let keys = self.part.words.keys_of(&docids)?;
        Ok(keys
            .iter()
            .filter_map(|key| split_passage_key(key))
            .filter(|&(_, number)| number == 0)
            .map(|(document, _)| document.to_vec())
            .collect())
    }

    /// It without the documents at `keys`.
    pub(super) fn without(&self, keys: &BTreeSet<&[u8]>) -> Result<Self, CorruptSegment> {
        Ok(self.less(self.part.passages_at(keys)?))
    }

    /// It with the passages `docids` deleted too.
    fn less(&self, docids: impl IntoIterator<Item = u32>) -> Self {
        let mut deleted = Arc::clone(&self.deleted);
        for docid in docids {
            Arc::make_mut(&mut deleted).insert(docid);
        }
        Self {
            part: Arc::clone(&self.part),
            deleted,
        }
    }
}

/// Several parts written as one, to take their place in the index.
#[derive(Debug)]
pub(super) struct Merged {
    inputs: Vec<Held>,
    /// The part written, and the input and docid each of its passages came
    /// from; `None` when the inputs had no live passage.
    output: Option<(Held, Vec<(usize, u32)>)>,
}

impl Merged {
    /// The live passages of `inputs` as one part.
    pub(super) fn of(inputs: Vec<Held>) -> Result<Self, IndexError> {
        let mut from: Vec<(Key, (usize, u32))> = Vec::new();
        for (input, held) in inputs.iter().enumerate() {
            let docids: Vec<u32> = held.live().collect();
            let keys = held.part.words.keys_of(&docids)?;
            from.extend(
                keys.into_iter()
                    .zip(docids.into_iter().map(|docid| (input, docid))),
            );
        }
        if from.is_empty() {
            return Ok(Self {
                inputs,
                output: None,
            });
        }
        // The merged segment numbers its documents in the keys' order.
        from.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let origins: Vec<(usize, u32)> = from.into_iter().map(|(_, origin)| origin).collect();
        let views: Vec<View<'_, Vec<u8>>> = inputs.iter().map(Held::words).collect();
        let part = Part {
            words: Segment::open(merge(&views)?)?,
            rows: origins
                .iter()
                .filter_map(|&(input, docid)| inputs.get(input)?.part.shared_row(docid))
                .map(Arc::clone)
                .collect(),
        };
        Ok(Self {
            inputs,
            output: Some((Held::new(part), origins)),
        })
    }

    /// `parts` with the merged one in place of those it was made of, less
    /// the passages deleted from them since.
    pub(super) fn replace(self, parts: &[Held]) -> Vec<Held> {
        let now: Vec<Option<&Held>> = self
            .inputs
            .iter()
            .map(|input| {
                parts
                    .iter()
                    .find(|held| Arc::ptr_eq(&held.part, &input.part))
            })
            .collect();
        let mut kept: Vec<Held> = parts
            .iter()
            .filter(|held| {
                self.inputs
                    .iter()
                    .all(|input| !Arc::ptr_eq(&held.part, &input.part))
            })
            .cloned()
            .collect();
        if let Some((merged, origins)) = self.output {
            let gone = (0..).zip(origins).filter_map(|(docid, (input, was))| {
                let held = now.get(input).copied().flatten()?;
                held.deleted.is_deleted(was).then_some(docid)
            });
            kept.push(merged.less(gone));
        }
        kept
    }
}

/// The key of passage `number` of the document at `key`: the document's
/// key, then the number big-endian.
fn passage_key(key: &[u8], number: u16) -> Vec<u8> {
    let mut passage = Vec::with_capacity(key.len().saturating_add(2));
    passage.extend_from_slice(key);
    passage.extend_from_slice(&number.to_be_bytes());
    passage
}

/// The document's key and the passage's number in a [`passage_key`].
pub(super) fn split_passage_key(passage: &[u8]) -> Option<(&[u8], u16)> {
    let (document, number) = passage.split_last_chunk::<2>()?;
    Some((document, u16::from_be_bytes(*number)))
}
