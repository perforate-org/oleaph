//! Bytes the index reads by range: in memory, or in a file never written
//! again.

use std::borrow::Cow;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use concorde_segment::Source;
use oleaph_codec::DecodeError;
use oleaph_wal::At as _;

/// Where the bytes are.
#[derive(Debug)]
pub(super) enum Stored {
    Memory(Vec<u8>),
    File(File),
}

impl Stored {
    /// How many bytes there are.
    pub(super) fn len(&self) -> io::Result<u64> {
        match self {
            Self::Memory(bytes) => u64::try_from(bytes.len()).map_err(io::Error::other),
            Self::File(file) => Ok(file.metadata()?.len()),
        }
    }

    /// The bytes in `range`, all of them.
    pub(super) fn read(&self, range: Range<u64>) -> io::Result<Cow<'_, [u8]>> {
        let len = usize::try_from(range.end.saturating_sub(range.start));
        let len = len.map_err(io::Error::other)?;
        match self {
            Self::Memory(bytes) => usize::try_from(range.start)
                .ok()
                .and_then(|start| bytes.get(start..start.checked_add(len)?))
                .map(Cow::Borrowed)
                .ok_or_else(|| io::ErrorKind::UnexpectedEof.into()),
            Self::File(file) => {
                let mut bytes = vec![0; len];
                file.read_exact_at(&mut bytes, range.start)?;
                Ok(Cow::Owned(bytes))
            }
        }
    }

    /// The bytes from `from` on, which are kept here no longer when they
    /// were in memory.
    pub(super) fn split_off(&mut self, from: u64) -> io::Result<Vec<u8>> {
        let end = self.len()?;
        match self {
            Self::Memory(bytes) => {
                let from = usize::try_from(from).map_err(io::Error::other)?;
                let tail = bytes.split_off(from.min(bytes.len()));
                bytes.shrink_to_fit();
                Ok(tail)
            }
            Self::File(_) => Ok(self.read(from..end)?.into_owned()),
        }
    }
}

/// A range of stored bytes, read as if it were all there is.
#[derive(Debug, Clone)]
pub(super) struct Section {
    stored: Arc<Stored>,
    start: u64,
    len: usize,
}

impl Section {
    /// The bytes of `stored` in `range`.
    pub(super) fn new(stored: &Arc<Stored>, range: Range<u64>) -> Result<Self, DecodeError> {
        let len = range.end.checked_sub(range.start);
        Ok(Self {
            stored: Arc::clone(stored),
            start: range.start,
            len: len
                .and_then(|len| usize::try_from(len).ok())
                .ok_or(DecodeError::Truncated)?,
        })
    }

    /// How many bytes it has.
    pub(super) fn len(&self) -> u64 {
        u64::try_from(self.len).unwrap_or(u64::MAX)
    }

    /// The bytes of the section in `range`, all of them.
    pub(super) fn slice(&self, range: Range<u64>) -> io::Result<Cow<'_, [u8]>> {
        if usize::try_from(range.end).map_or(true, |end| end > self.len) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let at = |within: u64| self.start.saturating_add(within);
        self.stored.read(at(range.start)..at(range.end))
    }
}

/// A range that cannot be read is empty, which the segment takes for a
/// damaged one.
impl Source for Section {
    fn size(&self) -> usize {
        self.len
    }

    fn read(&self, offset: usize, len: usize) -> Cow<'_, [u8]> {
        let range = || {
            let start = u64::try_from(offset).ok()?;
            Some(start..start.checked_add(u64::try_from(len).ok()?)?)
        };
        range()
            .and_then(|range| self.slice(range).ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::sync::Arc;

    use concorde_segment::Source as _;

    use super::{Section, Stored};

    /// The same ten bytes in memory and in a file.
    fn both() -> [Stored; 2] {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"0123456789").unwrap();
        [Stored::Memory(b"0123456789".to_vec()), Stored::File(file)]
    }

    #[test]
    fn a_section_reads_within_its_range() {
        for stored in both() {
            let stored = Arc::new(stored);
            let section = Section::new(&stored, 2..8).unwrap();
            assert_eq!(section.size(), 6);
            assert_eq!(&*section.read(1, 3), b"345", "{stored:?}");
            assert_eq!(&*section.slice(0..2).unwrap(), b"23", "{stored:?}");
            assert_eq!(&*section.read(0, 6), b"234567", "{stored:?}");
            assert!(section.read(5, 2).is_empty(), "past the end: {stored:?}");
            assert!(stored.read(8..11).is_err(), "past the end: {stored:?}");
        }
    }

    #[test]
    fn a_tail_is_split_off() {
        let [mut memory, mut file] = both();
        assert_eq!(memory.split_off(7).unwrap(), b"789");
        assert_eq!(memory.len().unwrap(), 7, "held once");
        assert_eq!(file.split_off(7).unwrap(), b"789");
        assert_eq!(file.len().unwrap(), 10, "a file stays as it is");
    }
}
