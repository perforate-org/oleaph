//! The lexical index: immutable concorde segments and their deletions.

use concorde_rank::Bm25Params;
use concorde_segment::{
    CorruptSegment, DeletedDocs, Document, FieldId, FieldSpec, Schema, Segment, SegmentWriter,
    View, merge, search,
};

use super::IndexError;
use crate::analyze::ANALYZER;

/// The one field a passage has: its words.
const TEXT: FieldId = FieldId::new(0);

/// The most segments the index keeps before it merges them all into one.
const MAX_SEGMENTS: usize = 8;

/// Segments, oldest first, each with the passages deleted from it since.
#[derive(Debug, Default)]
pub(super) struct Lexical {
    segments: Vec<Sealed>,
}

#[derive(Debug)]
struct Sealed {
    segment: Segment<Vec<u8>>,
    deleted: DeletedDocs,
}

impl Lexical {
    /// The image of a segment holding `passages` (each a key and its
    /// terms), or `None` when none has a term.
    pub(super) fn write(
        mut passages: Vec<(Vec<u8>, Vec<String>)>,
    ) -> Result<Option<Vec<u8>>, IndexError> {
        passages.retain(|(_, terms)| !terms.is_empty());
        if passages.is_empty() {
            return Ok(None);
        }
        passages.sort_by(|a, b| a.0.cmp(&b.0));
        let mut writer = SegmentWriter::new(schema()?);
        for (key, terms) in passages {
            let mut document = Document::new(key);
            document.add(TEXT, terms);
            writer.add(document)?;
        }
        Ok(Some(writer.finish()?))
    }

    /// Marks the passages at `keys` deleted, wherever a segment holds them.
    pub(super) fn forget(&mut self, keys: &[Vec<u8>]) -> Result<(), CorruptSegment> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut keys = keys.to_vec();
        keys.sort();
        let found = self
            .segments
            .iter()
            .map(|sealed| sealed.segment.docids_of(&keys))
            .collect::<Result<Vec<_>, _>>()?;
        for (sealed, docids) in self.segments.iter_mut().zip(found) {
            for docid in docids.into_iter().flatten() {
                sealed.deleted.insert(docid);
            }
        }
        Ok(())
    }

    /// Adds the segment `image` wrote by [`Self::write`], newest, and
    /// merges every segment into one when there are too many.
    pub(super) fn push(&mut self, image: Option<Vec<u8>>) -> Result<(), IndexError> {
        if let Some(image) = image {
            self.segments.push(Sealed::new(image)?);
        }
        if self.segments.len() > MAX_SEGMENTS {
            let merged = merge(&self.views())?;
            self.segments = vec![Sealed::new(merged)?];
        }
        Ok(())
    }

    /// The keys of the `wanted` live passages BM25 ranks highest for
    /// `terms`, best first.
    pub(super) fn search(
        &self,
        terms: &[String],
        wanted: usize,
    ) -> Result<Vec<Vec<u8>>, CorruptSegment> {
        if self.segments.is_empty() || terms.is_empty() {
            return Ok(Vec::new());
        }
        let terms: Vec<&[u8]> = terms.iter().map(String::as_bytes).collect();
        Ok(
            search(&self.views(), TEXT, &terms, Bm25Params::default(), wanted)?
                .into_iter()
                .map(|found| found.key().to_vec())
                .collect(),
        )
    }

    fn views(&self) -> Vec<View<'_, Vec<u8>>> {
        self.segments
            .iter()
            .map(|sealed| View::new(&sealed.segment, &sealed.deleted))
            .collect()
    }
}

impl Sealed {
    fn new(image: Vec<u8>) -> Result<Self, CorruptSegment> {
        Ok(Self {
            segment: Segment::open(image)?,
            deleted: DeletedDocs::new(),
        })
    }
}

fn schema() -> Result<Schema, IndexError> {
    Schema::new([FieldSpec::new(TEXT, ANALYZER)]).map_err(IndexError::Schema)
}
