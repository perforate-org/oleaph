//! The blocks that a file is made of.
//!
//! ```text
//! magic [4] | version u8 | first u64 | last u64 | highest u8 | dropped u64
//!   | raw u32 | size u32 | crc32c of the entries u32 | crc32c of all before u32
//!   | entries, compressed [size]
//! ```
//!
//! A crash may tear the last block of a file, so reading ends at the first
//! whose summary does not hold. Nothing is written behind that: a process
//! begins files of its own.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

use crc32c::crc32c;
use oleaph_codec::{DecodeError, Reader};

use crate::{Entry, Level, Moment};

/// The bytes of entries past which a block is full.
const FULL: usize = 256 << 10;
/// The most bytes of entries a block may claim to hold: those of a full one,
/// and of one more entry.
const MOST: u32 = 1 << 20;
const MAGIC: [u8; 4] = *b"OLLG";
const VERSION: u8 = 1;
/// The bytes of a summary.
const SUMMARY: usize = 46;
/// How hard Zstandard is to try: on lines of JSON, 1 leaves a fifth of them,
/// at some 400 MB a second.
const EFFORT: i32 = 1;

/// Entries that are to become a block.
#[derive(Debug, Default)]
pub(crate) struct Filling {
    /// When the calls began, and the highest level in them.
    spans: Option<Spans>,
    raw: Vec<u8>,
}

/// What the entries of a block span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spans {
    first: Moment,
    last: Moment,
    highest: Level,
}

impl Spans {
    fn of(entry: &Entry) -> Self {
        Self {
            first: entry.at(),
            last: entry.at(),
            highest: entry.highest(),
        }
    }

    fn with(self, other: Self) -> Self {
        Self {
            first: self.first.min(other.first),
            last: self.last.max(other.last),
            highest: self.highest.max(other.highest),
        }
    }
}

impl Filling {
    /// Adds `entry`.
    pub(crate) fn push(&mut self, entry: &Entry) -> io::Result<()> {
        let was = self.raw.len();
        if let Err(error) = entry.encode(&mut self.raw) {
            self.raw.truncate(was);
            return Err(error);
        }
        let of = Spans::of(entry);
        self.spans = Some(self.spans.map_or(of, |spans| spans.with(of)));
        Ok(())
    }

    /// Whether it is to be written before more is added.
    pub(crate) const fn is_full(&self) -> bool {
        self.raw.len() >= FULL
    }

    /// The block of its entries, after which `dropped` calls were not kept;
    /// `now` is when it is written, for a block of no entries.
    pub(crate) fn sealed(self, dropped: u64, now: Moment) -> io::Result<Vec<u8>> {
        let spans = self.spans.unwrap_or(Spans {
            first: now,
            last: now,
            highest: Level::Info,
        });
        let packed = zstd::bulk::compress(&self.raw, EFFORT)?;
        let length = |bytes: &[u8]| u32::try_from(bytes.len()).map_err(io::Error::other);
        let mut out = Vec::with_capacity(SUMMARY.saturating_add(packed.len()));
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&spans.first.millis().to_le_bytes());
        out.extend_from_slice(&spans.last.millis().to_le_bytes());
        out.push(spans.highest.tag());
        out.extend_from_slice(&dropped.to_le_bytes());
        out.extend_from_slice(&length(&self.raw)?.to_le_bytes());
        out.extend_from_slice(&length(&packed)?.to_le_bytes());
        out.extend_from_slice(&crc32c(&packed).to_le_bytes());
        out.extend_from_slice(&crc32c(&out).to_le_bytes());
        out.extend_from_slice(&packed);
        Ok(out)
    }
}

/// What tells whether a block is worth reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Summary {
    spans: Spans,
    dropped: u64,
    raw: u32,
    size: u32,
    crc: u32,
}

impl Summary {
    /// When the first of its calls began.
    pub(crate) const fn first(&self) -> Moment {
        self.spans.first
    }

    /// When the last of its calls began.
    pub(crate) const fn last(&self) -> Moment {
        self.spans.last
    }

    /// The highest level of a line, or of what a call came to, in it.
    pub(crate) const fn highest(&self) -> Level {
        self.spans.highest
    }

    /// How many calls were not kept before it was written.
    pub(crate) const fn dropped(&self) -> u64 {
        self.dropped
    }

    fn decode(bytes: &[u8; SUMMARY]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        if reader.read::<[u8; 4]>()? != MAGIC {
            return Err(DecodeError::Magic);
        }
        let version = reader.read()?;
        if version != VERSION {
            return Err(DecodeError::Version(version));
        }
        let summary = Self {
            spans: Spans {
                first: Moment::from_millis(reader.read()?),
                last: Moment::from_millis(reader.read()?),
                highest: Level::tagged(reader.read()?)?,
            },
            dropped: reader.read()?,
            raw: reader.read()?,
            size: reader.read()?,
            crc: reader.read()?,
        };
        let covered = bytes.len().saturating_sub(reader.remaining());
        let crc: u32 = reader.read()?;
        let holds = bytes.get(..covered).is_some_and(|all| crc32c(all) == crc);
        if !holds {
            return Err(DecodeError::Checksum);
        }
        if summary.raw > MOST {
            return Err(DecodeError::Invalid);
        }
        Ok(summary)
    }
}

/// A block of a file: its summary, and where its entries begin and end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placed {
    summary: Summary,
    at: u64,
    end: u64,
}

impl Placed {
    pub(crate) const fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Where its entries begin in its file.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }

    /// Where it ends in its file.
    pub(crate) const fn end(&self) -> u64 {
        self.end
    }

    /// Its entries, read from `file`: none of a block that was damaged.
    pub(crate) fn entries(&self, file: &mut (impl Read + Seek)) -> io::Result<Vec<Entry>> {
        let _at = file.seek(SeekFrom::Start(self.at))?;
        let mut packed = Vec::new();
        let _read = file
            .by_ref()
            .take(self.summary.size.into())
            .read_to_end(&mut packed)?;
        if crc32c(&packed) != self.summary.crc {
            return Ok(Vec::new());
        }
        let raw = usize::try_from(self.summary.raw).map_err(io::Error::other)?;
        let raw = zstd::bulk::decompress(&packed, raw)?;
        let mut reader = Reader::new(&raw);
        let mut entries = Vec::new();
        while reader.remaining() > 0 {
            entries.push(Entry::decode(&mut reader).map_err(io::Error::other)?);
        }
        Ok(entries)
    }
}

/// The blocks of `file`, as far as they are whole.
pub(crate) fn blocks(file: &mut (impl Read + Seek)) -> io::Result<Vec<Placed>> {
    blocks_from(file, 0)
}

/// Those that begin at `from`, where a block ends, or behind it.
pub(crate) fn blocks_from(file: &mut (impl Read + Seek), from: u64) -> io::Result<Vec<Placed>> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut at = file.seek(SeekFrom::Start(from))?;
    let mut blocks = Vec::new();
    let mut bytes = [0; SUMMARY];
    loop {
        match file.read_exact(&mut bytes) {
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(blocks),
            read => read?,
        }
        let Ok(summary) = Summary::decode(&bytes) else {
            return Ok(blocks);
        };
        let begins = at.saturating_add(u64::try_from(SUMMARY).map_err(io::Error::other)?);
        at = begins.saturating_add(summary.size.into());
        if at > end {
            return Ok(blocks);
        }
        blocks.push(Placed {
            summary,
            at: begins,
            end: at,
        });
        let _at = file.seek(SeekFrom::Start(at))?;
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor, Read, Seek, SeekFrom};

    use proptest::prelude::*;

    use super::{FULL, Filling, MOST, SUMMARY, blocks, crc32c};
    use crate::entry::tests::{entry, said};
    use crate::{Entry, Level, Moment};

    const NOW: Moment = Moment::from_millis(9);

    fn sealed(entries: &[Entry], dropped: u64) -> Vec<u8> {
        let mut filling = Filling::default();
        for entry in entries {
            filling.push(entry).unwrap();
        }
        filling.sealed(dropped, NOW).unwrap()
    }

    fn texts(entries: &[Entry]) -> Vec<String> {
        let lines = entries.iter().flat_map(|entry| entry.lines().iter());
        lines.map(|line| line.text().to_owned()).collect()
    }

    #[test]
    fn a_summary_tells_what_its_block_holds() {
        let entries = [
            said(5, &[(Level::Info, "b")]),
            said(3, &[(Level::Warn, "a"), (Level::Debug, "c")]),
            said(8, &[]),
        ];
        let mut file = Cursor::new([sealed(&entries, 4), sealed(&[], 2)].concat());
        let found = blocks(&mut file).unwrap();
        let [first, second] = found.as_slice() else {
            panic!("{found:?}");
        };
        let summary = first.summary();
        assert_eq!((summary.first().millis(), summary.last().millis()), (3, 8));
        assert_eq!((summary.highest(), summary.dropped()), (Level::Warn, 4));
        assert_eq!(first.at(), 46);
        assert_eq!(texts(&first.entries(&mut file).unwrap()), ["b", "a", "c"]);
        let empty = second.summary();
        assert_eq!((empty.first(), empty.last()), (NOW, NOW));
        assert_eq!((empty.highest(), empty.dropped()), (Level::Info, 2));
        assert_eq!(second.entries(&mut file).unwrap(), []);
    }

    #[test]
    fn a_block_is_full_at_its_size() {
        let mut filling = Filling::default();
        let entry = said(1, &[(Level::Info, &"x".repeat(1000))]);
        while !filling.is_full() {
            assert!(filling.raw.len() < FULL);
            filling.push(&entry).unwrap();
        }
        assert!(filling.raw.len() >= FULL);
        assert!(filling.raw.len() > 200_000, "of many calls");
        assert!(filling.sealed(0, NOW).unwrap().len() < 5000, "compressed");
    }

    #[test]
    fn reading_ends_where_a_file_was_torn() {
        let one = sealed(&[said(1, &[(Level::Info, "a")])], 0);
        let two = [one.as_slice(), &one].concat();
        for torn in one.len()..two.len() {
            let mut file = Cursor::new(&two[..torn]);
            assert_eq!(blocks(&mut file).unwrap().len(), 1, "{torn}");
        }
        assert_eq!(blocks(&mut Cursor::new(&two)).unwrap().len(), 2);
        assert_eq!(blocks(&mut Cursor::new([0; 200])).unwrap(), []);
    }

    #[test]
    fn a_block_that_claims_more_than_one_holds_is_none() {
        let one = sealed(&[said(1, &[])], 0);
        for (raw, found) in [(MOST, 1), (MOST + 1, 0)] {
            let mut bytes = one.clone();
            bytes[30..34].copy_from_slice(&raw.to_le_bytes());
            let crc = crc32c(&bytes[..SUMMARY - 4]);
            bytes[SUMMARY - 4..SUMMARY].copy_from_slice(&crc.to_le_bytes());
            assert_eq!(blocks(&mut Cursor::new(bytes)).unwrap().len(), found);
        }
    }

    /// A file on a disk that fails.
    struct Failing;

    impl Read for Failing {
        fn read(&mut self, _into: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("the disk"))
        }
    }

    impl Seek for Failing {
        fn seek(&mut self, _to: SeekFrom) -> io::Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn a_disk_that_fails_is_no_end_of_a_file() {
        assert!(blocks(&mut Failing).is_err());
    }

    #[test]
    fn what_was_damaged_is_passed_over() {
        let one = sealed(&[said(1, &[(Level::Info, "a")])], 0);
        for at in 0..one.len() {
            let mut bytes = [one.as_slice(), &one].concat();
            bytes[at] ^= 1;
            let mut file = Cursor::new(bytes);
            let found = blocks(&mut file).unwrap();
            if at < SUMMARY {
                assert_eq!(found, [], "{at}: the summary");
                continue;
            }
            let read = found.iter().map(|block| block.entries(&mut file).unwrap());
            assert_eq!(read.map(|read| read.len()).collect::<Vec<_>>(), [0, 1]);
        }
    }

    proptest! {
        #[test]
        fn a_block_reads_as_it_was_written(
            entries in proptest::collection::vec(entry(), 0..5),
            dropped: u64,
        ) {
            let mut file = Cursor::new(sealed(&entries, dropped));
            let found = blocks(&mut file).unwrap();
            prop_assert_eq!(found.len(), 1);
            prop_assert_eq!(found[0].summary().dropped(), dropped);
            let read = found[0].entries(&mut file).unwrap();
            prop_assert_eq!(texts(&read), texts(&entries));
            let highest = read.iter().map(|entry| {
                let levels = entry.lines().iter().map(crate::Line::level);
                levels.fold(entry.outcome().level(), Level::max)
            });
            let highest = highest.max().unwrap_or(Level::Info);
            prop_assert_eq!(found[0].summary().highest(), highest);
        }

        #[test]
        fn any_bytes_are_blocks_or_not_at_all(bytes: Vec<u8>) {
            let _found = blocks(&mut Cursor::new(bytes)).unwrap();
        }
    }
}
