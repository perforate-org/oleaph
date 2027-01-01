//! Segment files: `<first lsn as 20 digits>.wal`, a header, then frames.
//! A purged segment is renamed `<first lsn as 20 digits>.purged`, and cut
//! down a step at a time until it goes: see [`Purged`]. Or it is kept as
//! a spare, `<first lsn as 20 digits>.spare`, for a new segment to be
//! written over: see [`Segment::recycle`].
//!
//! ```text
//! header: magic "OLWL" | version u16 | flags u16 | first lsn u64 | salt u64 | anchor? | crc32c u32
//! ```
//!
//! The salt is drawn for each segment: see [`Salt`]. The checksum covers
//! the rest of the header.
//!
//! Flag bit 0 marks a signed segment, whose header has the 32-byte
//! digest of the record before its first one: the anchor its chain starts
//! from.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::marks::Marks;
use crate::at::At as _;
use crate::bytes;
use crate::checksum::crc32c;
use crate::disk::{self, Appender, sync_dir};
use crate::error::{Corruption, Error, Result};
use crate::frame::{self, Decoded, Salt, SyncMark};
use crate::lsn::{Lsn, LsnFiles};
use crate::seal::{self, Digest, Protection};

/// Size of the fixed part of the header in bytes.
const BASE_LEN: usize = 16 + Salt::LEN;
const ANCHOR_LEN: usize = 32;
const CRC_LEN: usize = 4;
/// Size of the longest header in bytes.
const LONGEST: usize = Format::Signed {
    anchor: Digest::GENESIS,
}
.header_len();

const MAGIC: [u8; 4] = *b"OLWL";
const VERSION: u16 = 1;
const FLAG_SIGNED: u16 = 1;
const FILES: LsnFiles = LsnFiles::new(".wal");
const PURGED: LsnFiles = LsnFiles::new(".purged");
const SPARE: LsnFiles = LsnFiles::new(".spare");
const DAMAGED: LsnFiles = LsnFiles::new(".damaged");

/// How much of a purged segment one [`Purged::shrink`] cuts off. Freeing
/// a file's blocks takes time in proportion to how many there are (13 to
/// 36 ms for a whole 64 MiB segment on ext4), which every sync of the log
/// waits behind; a step of this size takes under a millisecond.
const STEP: u64 = 1 << 20;

/// How the records of a segment are protected, as its header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Checksummed,
    /// Signed records whose chain starts from `anchor`.
    Signed {
        anchor: Digest,
    },
}

impl Format {
    /// Size of the header of a segment in this format.
    pub(crate) const fn header_len(self) -> usize {
        match self {
            Self::Checksummed => BASE_LEN + CRC_LEN,
            Self::Signed { .. } => BASE_LEN + ANCHOR_LEN + CRC_LEN,
        }
    }

    pub(crate) const fn protection(self) -> Protection {
        match self {
            Self::Checksummed => Protection::Checksum,
            Self::Signed { .. } => Protection::Signature,
        }
    }
}

/// A parsed segment header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    first: Lsn,
    salt: Salt,
    format: Format,
}

impl Header {
    pub(crate) const fn first(self) -> Lsn {
        self.first
    }

    pub(crate) const fn salt(self) -> Salt {
        self.salt
    }

    pub(crate) const fn format(self) -> Format {
        self.format
    }
}

/// What stands at a place between two records of a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    /// A [`SyncMark`].
    Mark,
    /// The frame of the next record, this long.
    Frame(usize),
}

/// One segment file, named by the first record it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Segment {
    first: Lsn,
    path: PathBuf,
    /// As its header says, once that was read or written.
    salt: Salt,
    /// Where some of its records are, for [`Segment::read`].
    marks: Marks,
}

impl Segment {
    fn in_dir(dir: &Path, first: Lsn) -> Self {
        Self {
            first,
            path: dir.join(FILES.name(first)),
            salt: Salt::default(),
            marks: Marks::default(),
        }
    }

    /// The first record the file name promises.
    pub(crate) const fn first(&self) -> Lsn {
        self.first
    }

    /// Where the file is.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// What its sync marks are salted with.
    pub(crate) const fn salt(&self) -> Salt {
        self.salt
    }

    /// Notes that the frame of record `lsn` starts at `offset`.
    pub(crate) fn mark(&mut self, lsn: Lsn, offset: u64) {
        self.marks.note(lsn, offset);
    }

    /// Takes `salt` and `marks`, found by reading all of the segment.
    pub(crate) fn index(&mut self, salt: Salt, marks: Marks) {
        self.salt = salt;
        self.marks = marks;
    }

    /// Reads the payload of record `lsn`, which the segment holds, from
    /// the last mark before it on, a frame's header at a time.
    ///
    /// The checksum is checked, and not the seal of a signed record: that
    /// needs the records before it.
    pub(crate) fn read(&self, lsn: Lsn) -> Result<Vec<u8>> {
        let (file, protection, mut next) = self.open_before(lsn)?;
        loop {
            let (found, at) = next;
            let mut head = [0; frame::HEADER_LEN];
            file.read_exact_at(&mut head, at)?;
            let len = match self.stands(Some(&head), next)? {
                Stands::Mark => {
                    next = (found, at.saturating_add(bytes::len_u64(SyncMark::LEN)));
                    continue;
                }
                Stands::Frame(len) => len,
            };
            if found == lsn {
                let mut whole = vec![0; len];
                file.read_exact_at(&mut whole, at)?;
                return self.payload(&whole, lsn, at, protection);
            }
            next = (found.next(), at.saturating_add(bytes::len_u64(len)));
        }
    }

    /// Its file, how its records are protected, and the last of them no later
    /// than `lsn` whose place is known, with where its frame starts.
    pub(crate) fn open_before(&self, lsn: Lsn) -> Result<(File, Protection, (Lsn, u64))> {
        let file = File::open(&self.path)?;
        let mut start = [0; LONGEST];
        let read = file.read_at(&mut start, 0)?;
        let header = parse_header(start.get(..read).unwrap_or_default());
        let format = header
            .ok_or_else(|| self.corrupt(0, unread_header(&start)))?
            .format();
        let first = (self.first, bytes::len_u64(format.header_len()));
        let before = self.marks.before(lsn).unwrap_or(first);
        Ok((file, format.protection(), before))
    }

    /// What stands at `at`, which starts with `head`: a mark, or else the
    /// frame of the record `expected`.
    pub(crate) fn stands(
        &self,
        head: Option<&[u8; frame::HEADER_LEN]>,
        (expected, at): (Lsn, u64),
    ) -> Result<Stands> {
        if head.is_some_and(SyncMark::starts) {
            return Ok(Stands::Mark);
        }
        let (found, len) = head.and_then(frame::peek).unwrap_or((Lsn::ZERO, 0));
        if found != expected {
            return Err(self.corrupt(at, Corruption::LsnMismatch { expected, found }));
        }
        Ok(Stands::Frame(frame::HEADER_LEN.saturating_add(len)))
    }

    /// The payload of record `lsn`, whose frame at `at` is `whole`,
    /// protected as `protection` says.
    pub(crate) fn payload(
        &self,
        whole: &[u8],
        lsn: Lsn,
        at: u64,
        protection: Protection,
    ) -> Result<Vec<u8>> {
        let record = match frame::decode(whole) {
            Decoded::Record { payload, .. } => payload,
            Decoded::Invalid(invalid) => return Err(self.corrupt(at, Corruption::Frame(invalid))),
            Decoded::End => return Err(self.corrupt(at, Corruption::BadHeader)),
        };
        let payload = match protection {
            Protection::Checksum => record,
            Protection::Signature => seal::payload(record)
                .map_err(|damage| self.corrupt(at, Corruption::Seal { lsn, damage }))?,
        };
        Ok(payload.to_vec())
    }

    /// That the segment is damaged at `offset`, for `reason`.
    pub(crate) fn corrupt(&self, offset: u64, reason: Corruption) -> Error {
        Error::Corrupt {
            path: self.path.clone(),
            offset,
            reason,
        }
    }

    /// The segments in `dir`, the purged ones not gone yet, and the
    /// spares, each oldest first. Other files are ignored.
    pub(crate) fn list(dir: &Path) -> io::Result<(Vec<Self>, Vec<Purged>, Vec<Spare>)> {
        let mut segments = Vec::new();
        let mut purged = Vec::new();
        let mut spares = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(first) = FILES.parse(&name) {
                segments.push(Self {
                    first,
                    path: entry.path(),
                    salt: Salt::default(),
                    marks: Marks::default(),
                });
            } else if let Some(first) = PURGED.parse(&name) {
                purged.push((first, Purged::open(entry.path())?));
            } else if let Some(first) = SPARE.parse(&name) {
                spares.push(Spare {
                    first,
                    path: entry.path(),
                });
            }
        }
        segments.sort_unstable_by_key(Self::first);
        purged.sort_unstable_by_key(|(first, _)| *first);
        spares.sort_unstable_by_key(|spare| spare.first);
        Ok((
            segments,
            purged.into_iter().map(|(_, purged)| purged).collect(),
            spares,
        ))
    }

    /// Takes the segment out of the log: renamed, so that no one reads it
    /// again, to be cut down and removed a step at a time. The rename is
    /// durable once the directory is synced; until then a crash may leave
    /// the segment whole, which the log purges again.
    pub(crate) fn purge(self) -> io::Result<Purged> {
        let to = self.path.with_file_name(PURGED.name(self.first));
        match disk::rename(&self.path, &to) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            renamed => renamed?,
        }
        Purged::open(to)
    }

    /// Keeps the segment as a spare, for [`Segment::recycle`]: renamed, so
    /// that no one reads it again. The rename is durable once the directory
    /// is synced; until then a crash may leave the segment whole, which the
    /// log purges again. `None` when the file is gone.
    pub(crate) fn spare(self) -> io::Result<Option<Spare>> {
        let Self { first, path, .. } = self;
        let to = path.with_file_name(SPARE.name(first));
        match disk::rename(&path, &to) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            renamed => renamed.map(|()| Some(Spare { first, path: to })),
        }
    }

    /// Creates the segment for `first` in `dir`, writes and syncs its header,
    /// and syncs `dir` so that the file survives a crash.
    pub(crate) fn create(dir: &Path, first: Lsn, format: Format) -> io::Result<(Self, Appender)> {
        let mut segment = Self::in_dir(dir, first);
        segment.salt = Salt::draw()?;
        let mut file = Appender::create_new(&segment.path)?;
        file.write_all(&header(first, segment.salt, format))?;
        file.sync_all()?;
        sync_dir(dir)?;
        Ok((segment, file))
    }

    /// Makes the segment for `first` in `dir` out of `spare`: writes its
    /// header over the spare's start, and the end mark after it, syncs
    /// them, and only then renames the spare, so that the log never finds
    /// a segment of its own with an old header. Syncs `dir` so that the
    /// segment survives a crash.
    ///
    /// The old frames past the mark stay: the log reads up to the mark,
    /// and the records written from then on go over them. Writing over
    /// blocks a file has makes each sync cheaper than growing a new file,
    /// which also has to record where its new blocks are.
    pub(crate) fn recycle(
        dir: &Path,
        spare: Spare,
        first: Lsn,
        format: Format,
    ) -> io::Result<(Self, Appender)> {
        let mut segment = Self::in_dir(dir, first);
        segment.salt = Salt::draw()?;
        let Spare { path, .. } = spare;
        let mut file = Appender::overwrite(&path)?;
        file.write_marked(&mut header(first, segment.salt, format), &frame::END)?;
        file.sync_data()?;
        file.rename(&segment.path)?;
        sync_dir(dir)?;
        Ok((segment, file))
    }

    /// Reopens the segment to append after its last valid frame at `len`,
    /// cutting off anything beyond it.
    pub(crate) fn reopen(&self, len: u64) -> io::Result<Appender> {
        let mut file = Appender::open(&self.path)?;
        if file.len()? != len {
            file.truncate(len)?;
        }
        Ok(file)
    }

    /// Takes the segment out of the log for good, and keeps its file for
    /// whoever looks into the damage it holds. The rename is durable once
    /// the directory is synced.
    pub(crate) fn set_aside(&self) -> io::Result<()> {
        match disk::rename(&self.path, &self.aside()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Makes the segment again in `dir`, whose file was set aside, with
    /// only the `valid` bytes at its start, header and all.
    pub(crate) fn restore(&self, dir: &Path, valid: &[u8]) -> io::Result<()> {
        disk::replace(dir, &self.path, ".restored-", |file| file.write_all(valid))
    }

    fn aside(&self) -> PathBuf {
        self.path.with_file_name(DAMAGED.name(self.first))
    }

    /// Deletes the file. A file that is already gone counts as deleted.
    pub(crate) fn remove(&self) -> io::Result<()> {
        match disk::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// A segment out of the log, kept to be written over by a new one: see
/// [`Segment::recycle`].
#[derive(Debug)]
pub(crate) struct Spare {
    /// The first record of the segment it was, which names it.
    first: Lsn,
    path: PathBuf,
}

impl Spare {
    /// Gives the spare up, to be cut down and removed as purged segments
    /// are: see [`Purged::shrink`].
    pub(crate) fn purge(self) -> io::Result<Purged> {
        let to = self.path.with_file_name(PURGED.name(self.first));
        match disk::rename(&self.path, &to) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            renamed => renamed?,
        }
        Purged::open(to)
    }
}

/// A purged segment, on its way out: see [`Purged::shrink`].
#[derive(Debug)]
pub(crate) struct Purged {
    path: PathBuf,
    /// The file, while it is there.
    file: Option<File>,
}

/// What one [`Purged::shrink`] left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shrunk {
    /// More of the file, for later steps.
    Some,
    /// Nothing: the file is gone.
    Gone,
}

impl Purged {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = match OpenOptions::new().write(true).open(&path) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { path, file })
    }

    /// Cuts the last [`STEP`] bytes off the file, or removes it once no
    /// more than that is left. What it cut need not be durable: the log
    /// never reads a purged segment.
    pub(crate) fn shrink(&mut self) -> io::Result<Shrunk> {
        let Some(file) = &self.file else {
            return Ok(Shrunk::Gone);
        };
        let len = file.metadata()?.len();
        if let Some(left) = len.checked_sub(STEP).filter(|left| *left > 0) {
            file.set_len(left)?;
            return Ok(Shrunk::Some);
        }
        self.file = None;
        match disk::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(Shrunk::Gone),
        }
    }
}

fn header(first: Lsn, salt: Salt, format: Format) -> Vec<u8> {
    let flags = match format {
        Format::Checksummed => 0,
        Format::Signed { .. } => FLAG_SIGNED,
    };
    let mut header = Vec::with_capacity(format.header_len());
    for part in [&MAGIC[..], &VERSION.to_le_bytes(), &flags.to_le_bytes()] {
        header.extend_from_slice(part);
    }
    header.extend_from_slice(&first.get().to_le_bytes());
    header.extend_from_slice(&salt.to_bytes());
    if let Format::Signed { anchor } = format {
        header.extend_from_slice(&anchor.to_bytes());
    }
    let crc = crc32c(&[&header]);
    header.extend_from_slice(&crc.to_le_bytes());
    header
}

/// The header at the start of `buf`, or `None` when `buf` does not start
/// with a whole header of this version.
pub(crate) fn parse_header(buf: &[u8]) -> Option<Header> {
    if bytes::array_at::<4>(buf, 0) != Some(MAGIC) || bytes::u16_at(buf, 4) != Some(VERSION) {
        return None;
    }
    let format = match bytes::u16_at(buf, 6)? {
        0 => Format::Checksummed,
        FLAG_SIGNED => Format::Signed {
            anchor: Digest::from_bytes(bytes::array_at(buf, BASE_LEN)?),
        },
        _ => return None,
    };
    let first = Lsn::new(bytes::u64_at(buf, 8)?);
    let salt = Salt::new(bytes::u64_at(buf, 16)?);
    let (header, crc) = buf.split_at_checked(format.header_len().checked_sub(CRC_LEN)?)?;
    if bytes::u32_at(crc, 0)? != crc32c(&[header]) {
        return None;
    }
    Some(Header {
        first,
        salt,
        format,
    })
}

/// What is wrong with the start of `buf`, which [`parse_header`] does not
/// read. A later version of the format keeps a header's length and where its
/// checksum lies, so that this one tells it from a damaged header.
pub(crate) fn unread_header(buf: &[u8]) -> Corruption {
    let checks = |len: usize| {
        let (header, crc) = buf.split_at_checked(len)?;
        (bytes::u32_at(crc, 0)? == crc32c(&[header])).then_some(())
    };
    let whole = checks(BASE_LEN).or_else(|| checks(LONGEST.saturating_sub(CRC_LEN)));
    match (bytes::array_at::<4>(buf, 0), bytes::u16_at(buf, 4)) {
        (Some(MAGIC), Some(version)) if whole.is_some() => Corruption::Version(version),
        _ => Corruption::BadHeader,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CRC_LEN, FILES, Format, Header, Purged, STEP, Segment, Shrunk, header, parse_header,
        unread_header,
    };
    use crate::checksum::crc32c;
    use crate::error::Corruption;
    use crate::frame::Salt;
    use crate::lsn::Lsn;
    use crate::seal::{Digest, Protection};

    const SIGNED: Format = Format::Signed {
        anchor: Digest::from_bytes([9; 32]),
    };

    #[test]
    fn a_header_of_another_version_is_told_from_a_damaged_one() {
        let mut bytes = header(Lsn::new(1), Salt::new(77), Format::Checksummed);
        bytes[4] = 9;
        assert_eq!(unread_header(&bytes), Corruption::BadHeader, "a flip");
        let end = bytes.len() - CRC_LEN;
        let crc = crc32c(&[&bytes[..end]]).to_le_bytes();
        bytes[end..].copy_from_slice(&crc);
        assert_eq!(unread_header(&bytes), Corruption::Version(9));
        assert_eq!(parse_header(&bytes), None);
    }

    #[test]
    fn headers_roundtrip() {
        let first = Lsn::new(0x0102_0304_0506_0708);
        for format in [Format::Checksummed, SIGNED] {
            let salt = Salt::new(77);
            let bytes = header(first, salt, format);
            assert_eq!(bytes.len(), format.header_len(), "{format:?} length");
            assert_eq!(&bytes[..4], b"OLWL", "magic");
            assert_eq!(
                parse_header(&bytes),
                Some(Header {
                    first,
                    salt,
                    format
                }),
                "{format:?} roundtrip"
            );
        }
        assert_eq!(Format::Checksummed.header_len(), 28, "checksummed length");
        assert_eq!(SIGNED.header_len(), 60, "signed length");
        assert_eq!(SIGNED.protection(), Protection::Signature, "signed");
        assert_eq!(
            Format::Checksummed.protection(),
            Protection::Checksum,
            "checksummed"
        );
    }

    #[test]
    fn foreign_headers_are_rejected() {
        for format in [Format::Checksummed, SIGNED] {
            let good = header(Lsn::new(1), Salt::new(77), format);
            for at in 0..good.len() {
                let mut bad = good.clone();
                bad[at] ^= 2;
                assert_eq!(parse_header(&bad), None, "byte {at} changed");
            }
            assert_eq!(
                parse_header(&good[..good.len() - 1]),
                None,
                "{format:?} short"
            );
        }
    }

    #[test]
    fn file_names_roundtrip() {
        let dir = std::path::Path::new("/wal");
        let segment = Segment::in_dir(dir, Lsn::new(42));
        let name = segment.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(name, "00000000000000000042.wal", "name");
        assert_eq!(FILES.parse(name), Some(Lsn::new(42)), "parse");
    }

    fn purged(len: u64) -> (tempfile::TempDir, std::path::PathBuf, Purged) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("00000000000000000001.purged");
        std::fs::File::create(&path).unwrap().set_len(len).unwrap();
        let purged = Purged::open(path.clone()).unwrap();
        (dir, path, purged)
    }

    #[test]
    fn a_segment_reopens_cut_to_the_length_asked() {
        let dir = tempfile::tempdir().unwrap();
        let segment = Segment::in_dir(dir.path(), Lsn::new(1));
        for len in [3, 2, 1, 0] {
            std::fs::write(segment.path(), b"abc").unwrap();
            drop(segment.reopen(len).unwrap());
            assert_eq!(std::fs::metadata(segment.path()).unwrap().len(), len);
        }
    }

    #[test]
    fn a_purged_file_goes_a_step_at_a_time() {
        let (_dir, path, mut purged) = purged(2 * STEP);
        assert_eq!(purged.shrink().unwrap(), Shrunk::Some, "one step");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), STEP, "cut");
        assert_eq!(
            purged.shrink().unwrap(),
            Shrunk::Gone,
            "a step's worth left goes whole"
        );
        assert!(!path.exists(), "removed");
        assert_eq!(purged.shrink().unwrap(), Shrunk::Gone, "and stays gone");
    }

    #[test]
    fn a_spare_someone_removed_purges_as_gone() {
        let dir = tempfile::tempdir().unwrap();
        let segment = Segment::in_dir(dir.path(), Lsn::new(3));
        std::fs::write(segment.path(), b"old").unwrap();
        let spare = segment.spare().unwrap().unwrap();
        std::fs::remove_file(dir.path().join("00000000000000000003.spare")).unwrap();
        let mut purged = spare.purge().unwrap();
        assert_eq!(purged.shrink().unwrap(), Shrunk::Gone, "nothing to remove");
        let gone = Segment::in_dir(dir.path(), Lsn::new(4));
        assert!(gone.spare().unwrap().is_none(), "no file, no spare");
    }

    #[test]
    fn a_segment_someone_removed_counts_as_gone() {
        let dir = tempfile::tempdir().unwrap();
        let gone = Segment::in_dir(dir.path(), Lsn::new(5));
        gone.remove().unwrap();
        assert_eq!(gone.purge().unwrap().shrink().unwrap(), Shrunk::Gone);
        // No system takes a name with a zero byte in it. Below a file, Windows
        // says that nothing is there, too.
        let unreachable = Segment::in_dir(&dir.path().join("no\0name"), Lsn::new(5));
        assert!(unreachable.remove().is_err(), "any other failure is told");
        assert!(unreachable.purge().is_err(), "of a purge too");
    }

    #[test]
    fn a_purged_file_someone_removed_counts_as_gone() {
        let (_dir, path, mut purged) = purged(STEP);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(purged.shrink().unwrap(), Shrunk::Gone, "gone");
    }
}
