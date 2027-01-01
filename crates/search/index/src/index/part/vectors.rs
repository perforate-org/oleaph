//! The embeddings of a part's passages: four-bit codes in memory, which a
//! search goes through, and the vectors where the part is stored, to score
//! the nearest again.
//!
//! A code is an eighth of its vector, and the 50 passages nearest a query are
//! all among the 100 that the codes put first (100 000 passages of MIRACL's
//! Japanese Wikipedia, embedded by the model Oleaph ships: December 2026).

use std::borrow::Cow;

use oleaph_codec::DecodeError;
use sextant_index::U4Row;

use crate::index::error::IndexError;
use crate::index::stored::Section;

/// The bytes of a component of a vector.
const COMPONENT: usize = 4;

/// An embedding, as little-endian `f32`s, and its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Vector<'a> {
    row: Cow<'a, [u8]>,
    code: Cow<'a, [u8]>,
}

impl<'a> Vector<'a> {
    /// The embedding `row`, coded.
    pub(super) fn coded(row: &'a [u8]) -> Self {
        let components: Vec<f32> = row
            .as_chunks::<COMPONENT>()
            .0
            .iter()
            .map(|component| f32::from_le_bytes(*component))
            .collect();
        Self {
            row: Cow::Borrowed(row),
            code: Cow::Owned(U4Row::encode(&components)),
        }
    }

    pub(super) fn row(&self) -> &[u8] {
        &self.row
    }

    pub(super) fn code(&self) -> &[u8] {
        &self.code
    }

    pub(super) fn into_row(self) -> Cow<'a, [u8]> {
        self.row
    }
}

/// How many bytes the code of a vector of `vector` bytes has.
pub(super) const fn code_len(vector: usize) -> usize {
    U4Row::stride(vector.div_euclid(COMPONENT))
}

/// The embeddings of a part.
#[derive(Debug)]
pub(super) struct Vectors {
    /// The docids of the embedded passages, in order.
    docids: Vec<u32>,
    /// Their codes end to end.
    codes: Vec<u8>,
    /// Their vectors end to end, `vector` bytes each.
    rows: Section,
    vector: usize,
}

impl Vectors {
    /// The vectors in `rows`, of `vector` bytes each, and the `codes` of
    /// them, of the passages `docids`.
    pub(super) fn new(docids: Vec<u32>, codes: Vec<u8>, (rows, vector): (Section, usize)) -> Self {
        Self {
            docids,
            codes,
            rows,
            vector,
        }
    }

    /// The docid and code of each embedded passage, in order.
    pub(super) fn codes(&self) -> impl Iterator<Item = (u32, U4Row<'_>)> {
        let codes = self.codes.chunks_exact(code_len(self.vector));
        self.docids.iter().copied().zip(codes.map(U4Row::new))
    }

    /// Whether they are as long as `vector`, if there are any.
    pub(super) fn takes(&self, vector: &[f32]) -> bool {
        self.docids.is_empty() || Some(self.vector) == vector.len().checked_mul(COMPONENT)
    }

    /// Whether the passage `docid` is embedded.
    pub(super) fn holds(&self, docid: u32) -> bool {
        self.docids.binary_search(&docid).is_ok()
    }

    /// The embedding of the passage `docid`, once it is embedded.
    pub(super) fn of(&self, docid: u32) -> Result<Option<Vector<'_>>, IndexError> {
        let Ok(at) = self.docids.binary_search(&docid) else {
            return Ok(None);
        };
        let len = code_len(self.vector);
        let code = at
            .checked_mul(len)
            .and_then(|start| self.codes.get(start..start.checked_add(len)?))
            .ok_or(DecodeError::Invalid)?;
        let within = |place: usize| u64::try_from(place.checked_mul(self.vector)?).ok();
        let (start, end) = within(at)
            .zip(at.checked_add(1).and_then(within))
            .ok_or(DecodeError::Invalid)?;
        Ok(Some(Vector {
            row: self.rows.slice(start..end)?,
            code: Cow::Borrowed(code),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Section, Vector, Vectors, code_len};
    use crate::index::stored::Stored;

    #[test]
    fn a_passage_has_its_own_vector_and_code() {
        let rows = [[1.0_f32, 0.5, -1.0], [0.25, 1.0, 0.0]].map(|row| {
            let bytes: Vec<u8> = row.iter().flat_map(|v| v.to_le_bytes()).collect();
            bytes
        });
        let coded = rows.each_ref().map(|row| Vector::coded(row));
        assert_ne!(coded[0].code(), coded[1].code());
        assert!(coded.iter().all(|each| each.code().len() == code_len(12)));
        let stored = Arc::new(Stored::Memory(rows.concat()));
        let vectors = Vectors::new(
            vec![2, 5],
            coded.iter().flat_map(|each| each.code().to_vec()).collect(),
            (Section::new(&stored, 0..24).unwrap(), 12),
        );
        let [second, fifth] = coded;
        assert_eq!(vectors.of(2).unwrap(), Some(second));
        assert_eq!(vectors.of(5).unwrap(), Some(fifth));
        assert_eq!(vectors.of(3).unwrap(), None);
        assert!(vectors.holds(5) && !vectors.holds(3));
        let docids: Vec<u32> = vectors.codes().map(|(docid, _)| docid).collect();
        assert_eq!(docids, [2, 5]);
    }
}
