//! The directory an index is saved in.
//!
//! ```text
//! <dir>/<n>.part   a part, written once and never again
//! <dir>/index      which parts make the index, and what was deleted from
//!                  each: replaced whole by every save
//! ```
//!
//! ```text
//! index: "OLIX" | version | flags | made u32 length and bytes
//!        | watermark u64 | parts u32
//!        | parts × (file u64 | runs u32 | runs × (start u32 | end u32))
//!        | crc32c u32
//! ```
//!
//! `made` tells what the passages were cut and embedded by: an index made
//! otherwise is not read. A part that reads back damaged is left out, and
//! its documents come back when the index next settles, as does all that
//! changed since the save. So a save syncs what it needs to be whole, and
//! nothing waits for one.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_codec::{DecodeError, Format, put_bytes};
use oleaph_storage::Version;
use oleaph_wal::disk;

use super::error::IndexError;
use super::part::Part;
use super::stored::Stored;

const FORMAT: Format = Format::new(*b"OLIX", 1);
const INDEX: &str = "index";
/// What the names of files being written start with.
const DRAFT: &str = "draft";
const PART: &str = "part";

/// The number of a part's file: no two parts of an index have the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FileId(u64);

/// An index's directory.
#[derive(Debug)]
pub(super) struct Folder {
    dir: PathBuf,
    /// The number of the next file.
    next: AtomicU64,
    made: Vec<u8>,
}

/// A part as a save lists it: its file, and the runs of documents deleted
/// from it, by docid.
pub(super) type Listed = (FileId, Vec<Range<u32>>);

/// An index as it was saved: its watermark and its parts.
pub(super) type Saved = (Version, Vec<(Part, Listed)>);

impl Folder {
    /// The directory `dir`, created if missing, and the index saved there,
    /// if one is that was made by `made`.
    pub(super) fn open(dir: &Path, made: Vec<u8>) -> Result<(Self, Saved), IndexError> {
        disk::create_dir_all(dir)?;
        let folder = Self {
            dir: dir.to_path_buf(),
            next: AtomicU64::new(0),
            made,
        };
        // An index that cannot be read is made again from what it indexes.
        let (watermark, listed) = match fs::read(dir.join(INDEX)) {
            Ok(framed) => folder.decode(&framed).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Default::default(),
            Err(error) => return Err(error.into()),
        };
        let parts: Vec<(Part, Listed)> = listed
            .into_iter()
            .filter_map(|(file, deleted)| {
                let part = fs::File::open(folder.path(file)).ok()?;
                let part = Part::open(Stored::File(part)).ok()?;
                Some((part, (file, deleted)))
            })
            .collect();
        let files: BTreeSet<FileId> = parts.iter().map(|&(_, (file, _))| file).collect();
        folder.sweep(&files)?;
        let last = files.last();
        let next = last.map_or(0, |&FileId(last)| last.saturating_add(1));
        folder.next.store(next, Ordering::Relaxed);
        Ok((folder, (watermark, parts)))
    }

    /// The part whose image `write` writes, in a new file.
    pub(super) fn put(
        &self,
        write: impl FnOnce(&mut dyn Write) -> Result<(), IndexError>,
    ) -> Result<(Part, FileId), IndexError> {
        let file = FileId(self.next.fetch_add(1, Ordering::Relaxed));
        let mut failed = None;
        let written = disk::create(&self.path(file), |out| {
            let mut out = BufWriter::new(out);
            if let Err(error) = write(&mut out) {
                failed = Some(error);
                return Err(io::ErrorKind::Other.into());
            }
            out.flush()
        });
        let stored = match (written, failed) {
            (Ok(written), _) => Stored::File(written),
            (Err(_), Some(error)) => return Err(error),
            (Err(error), None) => return Err(error.into()),
        };
        Ok((Part::open(stored)?, file))
    }

    /// Saves the index at `watermark` made of `parts`, and removes the files of others. No part may be put
    /// meanwhile.
    pub(super) fn save(&self, watermark: Version, parts: &[Listed]) -> Result<(), IndexError> {
        let framed = self.encode(watermark, parts)?;
        disk::replace(&self.dir, &self.dir.join(INDEX), DRAFT, |out| {
            out.write_all(&framed)
        })?;
        self.sweep(&parts.iter().map(|&(file, _)| file).collect())
    }

    /// Removes the directory and all in it.
    pub(super) fn remove(&self) -> Result<(), IndexError> {
        match fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Removes the files of parts that are not among `files`, and what a
    /// crash left half written.
    fn sweep(&self, files: &BTreeSet<FileId>) -> Result<(), IndexError> {
        let kept: BTreeSet<PathBuf> = files.iter().map(|&file| self.path(file)).collect();
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let is_part = path.extension() == Some(OsStr::new(PART));
            let is_draft = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(DRAFT));
            if is_draft || (is_part && !kept.contains(&path)) {
                disk::remove_file(&path)?;
            }
        }
        Ok(())
    }

    /// The watermark of the index saved in `dir`, whatever it was made by.
    pub(super) fn watermark(dir: &Path) -> Option<Version> {
        let framed = fs::read(dir.join(INDEX)).ok()?;
        let mut reader = FORMAT.read(&framed).ok()?;
        let _made = reader.bytes().ok()?;
        reader.read().ok().map(Version::new)
    }

    fn path(&self, FileId(file): FileId) -> PathBuf {
        self.dir.join(format!("{file}.{PART}"))
    }

    fn encode(&self, watermark: Version, parts: &[Listed]) -> io::Result<Vec<u8>> {
        let count = |len: usize| u32::try_from(len).map_err(io::Error::other);
        FORMAT.write(Vec::new(), |out| {
            put_bytes(out, &self.made)?;
            out.write_all(&watermark.get().to_le_bytes())?;
            out.write_all(&count(parts.len())?.to_le_bytes())?;
            for (FileId(file), deleted) in parts {
                out.write_all(&file.to_le_bytes())?;
                out.write_all(&count(deleted.len())?.to_le_bytes())?;
                let docids = deleted.iter().flat_map(|run| [run.start, run.end]);
                out.write_all(&docids.flat_map(u32::to_le_bytes).collect::<Vec<_>>())?;
            }
            Ok(())
        })
    }

    fn decode(&self, framed: &[u8]) -> Result<(Version, Vec<Listed>), DecodeError> {
        let mut reader = FORMAT.read(framed)?;
        if reader.bytes()? != self.made {
            return Err(DecodeError::Invalid);
        }
        let watermark = Version::new(reader.read()?);
        let parts: u32 = reader.read()?;
        let mut listed = Vec::new();
        for _ in 0..parts {
            let file = FileId(reader.read()?);
            let runs: u32 = reader.read()?;
            let deleted = (0..runs)
                .map(|_| Ok(reader.read()?..reader.read()?))
                .collect::<Result<_, DecodeError>>()?;
            listed.push((file, deleted));
        }
        reader.finish()?;
        Ok((watermark, listed))
    }
}
