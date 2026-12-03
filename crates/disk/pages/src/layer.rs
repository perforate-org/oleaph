//! The two kinds of checkpoint file, both written once and never again.
//!
//! A base holds every page from 0 up to its count, dense:
//!
//! ```text
//! page 0:      header, "OLPB" framed: count u64, zero padded
//! pages 1..:   page 0, page 1, ... page count - 1
//! after them:  crc32c u32 of each page, in the same order
//! ```
//!
//! An overlay holds only the pages one checkpoint changed:
//!
//! ```text
//! header: "OLPO" framed: count u64 | (page u64 | crc32c u32) * count,
//!         pages ascending, zero padded to whole pages
//! then:   the pages, in the same order
//! ```
//!
//! Both are read a page at a time at its offset, and each page read is
//! checked against its checksum.

use std::fs::File;
use std::io::{self, BufWriter, Read as _, Write};
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Format, Reader};

use crate::page::{Bytes, PAGE, checksum};
use crate::{PageId, PagesError};

const BASE: Format = Format::new(*b"OLPB", 1);
const OVERLAY: Format = Format::new(*b"OLPO", 1);

/// The page size as a file offset.
const PAGE_BYTES: u64 = 4096;
/// Magic, version and flags, then the count: what a header starts with.
const LEAD: usize = 16;
/// One entry of an overlay's index: the page and its checksum.
const ENTRY: usize = 12;
/// The checksum that ends a framed header.
const TRAILER: usize = 4;

/// An offset past the end of what a file can hold.
fn too_large() -> io::Error {
    io::Error::other("a checkpoint file would be larger than a file can be")
}

/// `pages` whole pages, as a file offset.
fn pages(count: u64) -> io::Result<u64> {
    count.checked_mul(PAGE_BYTES).ok_or_else(too_large)
}

/// Rounds `len` up to whole pages.
fn whole_pages(len: u64) -> io::Result<u64> {
    pages(len.div_ceil(PAGE_BYTES))
}

/// A base file: every page below its count.
#[derive(Debug)]
pub(crate) struct Base {
    file: File,
    path: PathBuf,
    count: u64,
}

impl Base {
    /// Opens the base at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let file = File::open(path)?;
        let mut header = vec![0; PAGE];
        file.read_exact_at(&mut header, 0)?;
        let count = header_lead(&header, path)?;
        let framed_len = LEAD.saturating_add(TRAILER);
        let framed = header.get(..framed_len).ok_or_else(|| PagesError::Header {
            path: path.to_path_buf(),
            error: DecodeError::Truncated,
        })?;
        let mut reader = BASE.read(framed).map_err(|error| PagesError::Header {
            path: path.to_path_buf(),
            error,
        })?;
        let read: u64 = reader.read().map_err(|error| PagesError::Header {
            path: path.to_path_buf(),
            error,
        })?;
        if read != count {
            return Err(PagesError::Header {
                path: path.to_path_buf(),
                error: DecodeError::Invalid,
            });
        }
        Ok(Self {
            file,
            path: path.to_path_buf(),
            count,
        })
    }

    /// How many pages it holds: those below this number.
    pub(crate) const fn count(&self) -> u64 {
        self.count
    }

    /// Page `id`, if the base holds it.
    pub(crate) fn read(&self, id: PageId) -> Result<Option<Bytes>, PagesError> {
        if id.get() >= self.count {
            return Ok(None);
        }
        let mut page = [0; PAGE];
        self.file
            .read_exact_at(&mut page, pages(id.get().saturating_add(1))?)?;
        let mut crc = [0; 4];
        let sums = pages(self.count.saturating_add(1))?;
        let sum_at = sums
            .checked_add(id.get().checked_mul(4).ok_or_else(too_large)?)
            .ok_or_else(too_large)?;
        self.file.read_exact_at(&mut crc, sum_at)?;
        if checksum(&page) != u32::from_le_bytes(crc) {
            return Err(PagesError::Damaged {
                path: self.path.clone(),
                page: id,
            });
        }
        Ok(Some(page))
    }

    /// Writes a base of the pages below `count` to `out`, each as `page`
    /// reads it.
    pub(crate) fn write(
        out: &mut File,
        count: u64,
        mut page: impl FnMut(PageId) -> Result<Bytes, PagesError>,
    ) -> Result<(), PagesError> {
        let mut out = BufWriter::new(out);
        let header = BASE.write(Vec::new(), |body| body.write_all(&count.to_le_bytes()))?;
        write_padded(&mut out, &header)?;
        let mut sums = Vec::new();
        for number in 0..count {
            let bytes = page(PageId::new(number))?;
            out.write_all(&bytes)?;
            sums.extend_from_slice(&checksum(&bytes).to_le_bytes());
        }
        out.write_all(&sums)?;
        out.flush()?;
        Ok(())
    }
}

/// An overlay file: the pages one checkpoint changed.
#[derive(Debug)]
pub(crate) struct Overlay {
    file: File,
    path: PathBuf,
    /// Where its pages start.
    start: u64,
    /// Its pages, ascending, each with its checksum.
    index: Vec<(PageId, u32)>,
}

impl Overlay {
    /// Opens the overlay at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let file = File::open(path)?;
        let mut lead = [0; LEAD];
        file.read_exact_at(&mut lead, 0)?;
        let count = header_lead(&lead, path)?;
        let framed_len = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(ENTRY))
            .and_then(|entries| entries.checked_add(TRAILER))
            .and_then(|tail| tail.checked_add(LEAD))
            .ok_or_else(too_large)?;
        let mut framed = vec![0; framed_len];
        file.read_exact_at(&mut framed, 0)?;
        let header = |error| PagesError::Header {
            path: path.to_path_buf(),
            error,
        };
        let reader = OVERLAY.read(&framed).map_err(header)?;
        let index = read_index(reader).map_err(header)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            start: whole_pages(u64::try_from(framed_len).map_err(|_| too_large())?)?,
            index,
        })
    }

    /// Page `id`, if the overlay holds it.
    pub(crate) fn read(&self, id: PageId) -> Result<Option<Bytes>, PagesError> {
        let Ok(position) = self.index.binary_search_by_key(&id, |(page, _)| *page) else {
            return Ok(None);
        };
        let Some((_, crc)) = self.index.get(position) else {
            return Ok(None);
        };
        let mut page = [0; PAGE];
        let at = self
            .start
            .checked_add(pages(u64::try_from(position).map_err(|_| too_large())?)?)
            .ok_or_else(too_large)?;
        self.file.read_exact_at(&mut page, at)?;
        if checksum(&page) != *crc {
            return Err(PagesError::Damaged {
                path: self.path.clone(),
                page: id,
            });
        }
        Ok(Some(page))
    }

    /// One past the highest page it holds: 0 when it holds none.
    pub(crate) fn end(&self) -> u64 {
        self.index
            .last()
            .map_or(0, |(page, _)| page.get().saturating_add(1))
    }

    /// Writes an overlay of `changed`, ascending, to `out`.
    pub(crate) fn write<'p>(
        out: &mut File,
        changed: impl ExactSizeIterator<Item = (PageId, &'p Bytes)> + Clone,
    ) -> io::Result<()> {
        let mut out = BufWriter::new(out);
        let count = u64::try_from(changed.len()).map_err(|_| too_large())?;
        let header = OVERLAY.write(Vec::new(), |body| {
            body.write_all(&count.to_le_bytes())?;
            for (page, bytes) in changed.clone() {
                body.write_all(&page.get().to_le_bytes())?;
                body.write_all(&checksum(bytes).to_le_bytes())?;
            }
            Ok(())
        })?;
        write_padded(&mut out, &header)?;
        for (_, bytes) in changed {
            out.write_all(bytes)?;
        }
        out.flush()
    }
}

/// The count a header's first bytes name, after checking the magic and
/// version are some checkpoint file's.
fn header_lead(lead: &[u8], path: &Path) -> Result<u64, PagesError> {
    let count = lead
        .get(8..LEAD)
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
        .ok_or_else(|| PagesError::Header {
            path: path.to_path_buf(),
            error: DecodeError::Truncated,
        })?;
    Ok(u64::from_le_bytes(count))
}

/// An overlay's index, ascending.
fn read_index(mut reader: Reader<'_>) -> Result<Vec<(PageId, u32)>, DecodeError> {
    let count: u64 = reader.read()?;
    let mut index: Vec<(PageId, u32)> = Vec::new();
    for _ in 0..count {
        let page = PageId::new(reader.read()?);
        if index.last().is_some_and(|(last, _)| *last >= page) {
            return Err(DecodeError::Invalid);
        }
        index.push((page, reader.read()?));
    }
    reader.finish()?;
    Ok(index)
}

/// Writes `header` and zeros up to the next whole page.
fn write_padded(out: &mut impl Write, header: &[u8]) -> io::Result<()> {
    out.write_all(header)?;
    let len = u64::try_from(header.len()).map_err(|_| too_large())?;
    let padding = whole_pages(len)?.saturating_sub(len);
    let _padded: u64 = io::copy(&mut io::repeat(0).take(padding), out)?;
    Ok(())
}
