//! A part as bytes, in memory or in a file:
//!
//! ```text
//! words:   a concorde segment of the passages' words
//! whole:   a concorde segment of the documents' words
//! starts:  the docid of each document's first passage, u32 each
//! records: each passage's record, by docid
//! ends:    where each record ends among them, u64 each
//! columns: the passages' facts by value, as [`columns`](super::columns) has them
//! vectors: the embedding of each passage that is embedded, by docid
//! dense:   the docids of those, u32 each
//! squares: the square of the length of each of those, f32 each; nothing where
//!          each is 1
//! codes:   the four-bit code of each of their embeddings
//! footer:  "OLIP" | version | flags | words len u64 | whole len u64
//!          | documents u32 | records len u64
//!          | columns len u64 | count u32 | dense count u32 | vector len u32
//!          | squares count u32 | crc32c of all before it u32 | crc32c of the footer u32
//! record:  value hash [32] | title len u32 | title | text len u32 | text
//!          | facts len u32 | facts | late-interaction vectors u32 each
//! ```
//!
//! Integers are little endian.

use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::Range;

use blake3::Hash;
use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_infer::LateVectors;

use super::columns::{self, Posted};
use super::vectors::{Vector, code_len};
use crate::facts::Facts;
use crate::index::error::IndexError;
use crate::index::stored::Stored;

const FORMAT: Format = Format::new(*b"OLIP", 1);
/// The framed footer: its header, body and checksum.
const FOOTER: u64 = 68;
/// How much of a file is checked at a time.
const CHECKED: usize = 1 << 20;

/// What a part keeps of a passage beside its words and its embedding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::index) struct Record {
    /// What its document is called, in the first of its passages alone.
    title: String,
    text: String,
    late: Option<LateVectors>,
    /// The hash of its document's value.
    value: Hash,
    /// What its document states.
    facts: Facts,
}

impl Record {
    pub(super) fn new((title, text): (String, String), (value, facts): (Hash, Facts)) -> Self {
        Self {
            title,
            text,
            late: None,
            value,
            facts,
        }
    }

    /// Has it keep the late-interaction vectors `late` of its text.
    pub(super) fn answer_by(&mut self, late: Option<LateVectors>) {
        self.late = late;
    }

    pub(super) fn title(&self) -> &str {
        &self.title
    }

    pub(in crate::index) fn text(&self) -> &str {
        &self.text
    }

    pub(in crate::index) const fn late(&self) -> Option<&LateVectors> {
        self.late.as_ref()
    }

    pub(super) const fn value(&self) -> Hash {
        self.value
    }

    pub(super) const fn facts(&self) -> &Facts {
        &self.facts
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        out.extend_from_slice(self.value.as_bytes());
        put_bytes(&mut out, self.title.as_bytes())?;
        put_bytes(&mut out, self.text.as_bytes())?;
        put_bytes(&mut out, self.facts.as_bytes())?;
        let words = self.late.iter().flat_map(LateVectors::words);
        out.extend(words.flat_map(|word| word.to_le_bytes()));
        Ok(out)
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let value = Hash::from_bytes(reader.read()?);
        let mut string = || {
            let string = reader.bytes()?.to_vec();
            String::from_utf8(string).map_err(|_| DecodeError::Invalid)
        };
        let (title, text) = (string()?, string()?);
        let facts = Facts::from_bytes(reader.bytes()?.to_vec());
        let (words, []) = reader.rest().as_chunks::<4>() else {
            return Err(DecodeError::Truncated);
        };
        let words: Vec<u32> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
        Ok(Self {
            title,
            text,
            late: (!words.is_empty()).then(|| LateVectors::from_words(words)),
            value,
            facts,
        })
    }
}

/// The segments of a part, and where each document starts.
#[derive(Debug, Clone, Copy)]
pub(super) struct Segments<'a> {
    /// Of the passages.
    words: &'a [u8],
    /// Of the documents.
    whole: &'a [u8],
    /// The docid of each document's first passage.
    starts: &'a [u32],
}

impl<'a> Segments<'a> {
    /// The segment `words` of passages and the segment `whole` of their
    /// documents, whose first passages are at `starts`.
    pub(super) const fn new(words: &'a [u8], whole: &'a [u8], starts: &'a [u32]) -> Self {
        Self {
            words,
            whole,
            starts,
        }
    }
}

/// Writes to `out` the image of the part with the `segments`, the encoded
/// `records` of its passages and the columns of their facts, whose `terms` are
/// in order, and `vectors`, by docid: one for each passage that is embedded.
pub(super) fn write<'a>(
    out: &mut dyn Write,
    segments: Segments<'_>,
    records: impl Iterator<Item = Result<Cow<'a, [u8]>, IndexError>>,
    terms: impl Iterator<Item = Result<Posted, IndexError>>,
    vectors: impl Iterator<Item = Result<(u32, Vector<'a>), IndexError>>,
) -> Result<(), IndexError> {
    let mut out = Summed {
        out,
        sum: 0,
        len: 0,
    };
    out.write_all(segments.words)?;
    out.write_all(segments.whole)?;
    for start in segments.starts {
        out.write_all(&start.to_le_bytes())?;
    }
    let mut ends: Vec<u64> = Vec::new();
    let mut end = 0_u64;
    for record in records {
        let record = record?;
        out.write_all(&record)?;
        end = end.saturating_add(length(&record)?);
        ends.push(end);
    }
    for each in &ends {
        out.write_all(&each.to_le_bytes())?;
    }
    let before = out.len;
    columns::write(&mut out, terms)?;
    let columns = out.len.saturating_sub(before);
    let (mut dense, mut codes, mut squares) = (Vec::new(), Vec::new(), Vec::new());
    let mut len = 0;
    for embedded in vectors {
        let (docid, vector) = embedded?;
        len = vector.row().len();
        out.write_all(vector.row())?;
        dense.push(docid);
        codes.extend_from_slice(vector.code());
        squares.push(vector.square());
    }
    for docid in &dense {
        out.write_all(&docid.to_le_bytes())?;
    }
    if squares.iter().all(|square| square.total_cmp(&1.0).is_eq()) {
        squares.clear();
    }
    for square in &squares {
        out.write_all(&square.to_le_bytes())?;
    }
    out.write_all(&codes)?;
    let (count, dense, vector) = (small(ends.len())?, small(dense.len())?, small(len)?);
    let squares = small(squares.len())?;
    let Summed { out, sum, .. } = out;
    let _out = FORMAT.write(out, |out| {
        out.write_all(&length(segments.words)?.to_le_bytes())?;
        out.write_all(&length(segments.whole)?.to_le_bytes())?;
        out.write_all(&small(segments.starts.len())?.to_le_bytes())?;
        out.write_all(&end.to_le_bytes())?;
        out.write_all(&columns.to_le_bytes())?;
        out.write_all(&count.to_le_bytes())?;
        out.write_all(&dense.to_le_bytes())?;
        out.write_all(&vector.to_le_bytes())?;
        out.write_all(&squares.to_le_bytes())?;
        out.write_all(&sum.to_le_bytes())
    })?;
    Ok(())
}

fn length(bytes: &[u8]) -> io::Result<u64> {
    length_of(bytes.len())
}

fn length_of(count: usize) -> io::Result<u64> {
    u64::try_from(count).map_err(io::Error::other)
}

fn small(count: usize) -> io::Result<u32> {
    u32::try_from(count).map_err(io::Error::other)
}

/// A writer that keeps the checksum and length of what went through it.
struct Summed<'a> {
    out: &'a mut dyn Write,
    sum: u32,
    len: u64,
}

impl Write for Summed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.out.write(buf)?;
        let through = buf.get(..written).unwrap_or(buf);
        self.sum = crc32c::crc32c_append(self.sum, through);
        self.len = self.len.saturating_add(length(through)?);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Where the pieces of an image are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    words: Range<u64>,
    whole: Range<u64>,
    starts: Range<u64>,
    records: Range<u64>,
    ends: Range<u64>,
    columns: Range<u64>,
    vectors: Range<u64>,
    dense: Range<u64>,
    squares: Range<u64>,
    codes: Range<u64>,
    count: u32,
    /// The bytes of one vector, 0 when there are none.
    vector: u32,
}

impl Layout {
    /// The layout of the image `stored`, every byte of which was checked.
    pub(super) fn read(stored: &Stored) -> Result<Self, IndexError> {
        let len = stored.len()?;
        let body = len.checked_sub(FOOTER).ok_or(DecodeError::Truncated)?;
        let framed = stored.read(body..len)?;
        let mut footer = FORMAT.read(&framed)?;
        let (words, whole): (u64, u64) = (footer.read()?, footer.read()?);
        let (starts, records): (u32, u64) = (footer.read()?, footer.read()?);
        let columns: u64 = footer.read()?;
        let (count, dense): (u32, u32) = (footer.read()?, footer.read()?);
        let (vector, squares): (u32, u32) = (footer.read()?, footer.read()?);
        let sum: u32 = footer.read()?;
        footer.finish()?;
        if summed(stored, body)? != sum {
            return Err(DecodeError::Checksum.into());
        }
        if squares != 0 && squares != dense {
            return Err(DecodeError::Invalid.into());
        }
        let ends = u64::from(count).saturating_mul(8);
        let vectors = u64::from(dense).saturating_mul(u64::from(vector));
        let code = usize::try_from(vector).map_or(usize::MAX, code_len);
        let codes = u64::from(dense).saturating_mul(length_of(code)?);
        let dense = u64::from(dense).saturating_mul(4);
        let mut at = 0_u64;
        let mut next = |piece: u64| {
            let start = at;
            at = at.checked_add(piece).ok_or(DecodeError::Invalid)?;
            Ok::<_, DecodeError>(start..at)
        };
        let layout = Self {
            words: next(words)?,
            whole: next(whole)?,
            starts: next(u64::from(starts).saturating_mul(4))?,
            records: next(records)?,
            ends: next(ends)?,
            columns: next(columns)?,
            vectors: next(vectors)?,
            dense: next(dense)?,
            squares: next(u64::from(squares).saturating_mul(4))?,
            codes: next(codes)?,
            count,
            vector,
        };
        if layout.codes.end == body {
            Ok(layout)
        } else {
            Err(DecodeError::Invalid.into())
        }
    }

    /// The segment of the passages' words.
    pub(super) fn words(&self) -> Range<u64> {
        self.words.clone()
    }

    /// The segment of the documents' words.
    pub(super) fn whole(&self) -> Range<u64> {
        self.whole.clone()
    }

    /// The docids of the documents' first passages.
    pub(super) fn starts(&self) -> Range<u64> {
        self.starts.clone()
    }

    pub(super) fn records(&self) -> Range<u64> {
        self.records.clone()
    }

    pub(super) fn ends(&self) -> Range<u64> {
        self.ends.clone()
    }

    /// The columns of the passages' facts.
    pub(super) fn columns(&self) -> Range<u64> {
        self.columns.clone()
    }

    /// The docids of the passages that have a vector.
    pub(super) fn dense(&self) -> Range<u64> {
        self.dense.clone()
    }

    /// The squares of the lengths of those, if any is not 1.
    pub(super) fn squares(&self) -> Range<u64> {
        self.squares.clone()
    }

    /// The codes of the vectors, which nothing comes after.
    pub(super) fn codes(&self) -> Range<u64> {
        self.codes.clone()
    }

    pub(super) fn vectors(&self) -> Range<u64> {
        self.vectors.clone()
    }

    /// How many passages the part has.
    pub(super) const fn count(&self) -> u32 {
        self.count
    }

    /// The bytes of one vector, 0 when there are none.
    pub(super) const fn vector(&self) -> u32 {
        self.vector
    }
}

/// The checksum of the first `len` bytes of `stored`.
fn summed(stored: &Stored, len: u64) -> io::Result<u32> {
    let mut sum = 0;
    for at in (0..len).step_by(CHECKED) {
        let next = at.saturating_add(length_of(CHECKED)?).min(len);
        sum = crc32c::crc32c_append(sum, &stored.read(at..next)?);
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::io::{BufWriter, Write as _};

    use oleaph_infer::LateVectors;
    use proptest::prelude::*;

    use super::{CHECKED, Layout, Record, Segments, Summed, Vector, write};
    use crate::facts::Facts;
    use crate::index::stored::Stored;

    fn image(words: &[u8], records: &[&[u8]], vectors: &[(u32, [f32; 2])]) -> Vec<u8> {
        let mut out = Vec::new();
        let records = records.iter().map(|record| Ok(Cow::Borrowed(*record)));
        let terms = [Ok((b"term".to_vec(), vec![0]).into())];
        let rows: Vec<(u32, Vec<u8>)> = vectors
            .iter()
            .map(|(docid, row)| (*docid, row.iter().flat_map(|v| v.to_le_bytes()).collect()))
            .collect();
        write(
            &mut out,
            Segments {
                words,
                whole: b"titles",
                starts: &[0],
            },
            records,
            terms.into_iter(),
            rows.iter()
                .map(|(docid, row)| Ok((*docid, Vector::coded(row)))),
        )
        .unwrap();
        out
    }

    #[test]
    fn an_image_lays_its_pieces_end_to_end() {
        let bytes = image(b"words", &[b"one", b"four"], &[(1, [1.0, -1.0])]);
        assert_eq!(bytes.len(), 5 + 6 + 4 + 7 + 16 + 56 + 8 + 4 + 4 + 5 + 68);
        assert_eq!(&bytes[102..106], b"\x01\0\0\0", "the second alone");
        let layout = Layout::read(&Stored::Memory(bytes)).unwrap();
        let expected = Layout {
            words: 0..5,
            whole: 5..11,
            starts: 11..15,
            records: 15..22,
            ends: 22..38,
            columns: 38..94,
            vectors: 94..102,
            dense: 102..106,
            squares: 106..110,
            codes: 110..115,
            count: 2,
            vector: 8,
        };
        assert_eq!(layout, expected);
    }

    #[test]
    fn how_long_vectors_are_is_left_out_where_all_are_one_long() {
        let lengths = |vectors: &[(u32, [f32; 2])]| {
            let bytes = image(b"words", &[b"one", b"four"], vectors);
            let squares = Layout::read(&Stored::Memory(bytes)).unwrap().squares();
            squares.end - squares.start
        };
        assert_eq!(lengths(&[(0, [1.0, 0.0]), (1, [0.6, -0.8])]), 0);
        assert_eq!(lengths(&[(0, [1.0, 0.0]), (1, [0.6, 0.0])]), 8);
    }

    #[test]
    fn what_is_summed_flushes_as_what_it_writes_to_does() {
        let mut buffered = BufWriter::new(Vec::new());
        let mut summed = Summed {
            out: &mut buffered,
            sum: 0,
            len: 0,
        };
        summed.write_all(b"held").unwrap();
        summed.flush().unwrap();
        assert_eq!((summed.sum, summed.len), (crc32c::crc32c(b"held"), 4));
        assert_eq!(buffered.get_ref(), b"held", "none held back");
    }

    #[test]
    fn a_change_to_any_byte_is_seen() {
        let whole = image(b"words", &[b"one"], &[]);
        for at in 0..whole.len() {
            let mut bytes = whole.clone();
            bytes[at] ^= 1;
            assert!(Layout::read(&Stored::Memory(bytes)).is_err(), "at {at}");
            let cut = whole[..at].to_vec();
            assert!(Layout::read(&Stored::Memory(cut)).is_err(), "cut at {at}");
        }
    }

    #[test]
    fn a_large_image_is_checked_to_its_end() {
        let words = vec![7; CHECKED + 9];
        let mut bytes = image(&words, &[], &[]);
        assert!(
            Layout::read(&Stored::Memory(bytes.clone())).is_ok(),
            "whole"
        );
        bytes[words.len() - 1] = 8;
        assert!(Layout::read(&Stored::Memory(bytes)).is_err(), "changed");
    }

    proptest! {
        #[test]
        fn a_record_comes_back(
            texts in (".{0,20}", ".{0,20}"),
            late in prop::option::of(prop::collection::vec(any::<u32>(), 1..5)),
            value: [u8; 32],
            facts: Vec<u8>,
        ) {
            let facts = Facts::from_bytes(facts);
            let mut record = Record::new(texts, (value.into(), facts));
            record.answer_by(late.map(LateVectors::from_words));
            prop_assert_eq!(Record::decode(&record.encode().unwrap()), Ok(record));
        }

        #[test]
        fn any_bytes_decode_or_fail(bytes in prop::collection::vec(any::<u8>(), 0..80)) {
            let _record = Record::decode(&bytes);
            let _layout = Layout::read(&Stored::Memory(bytes));
        }
    }
}
