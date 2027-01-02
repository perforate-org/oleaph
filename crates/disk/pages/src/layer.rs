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

use std::collections::BTreeMap;
use std::io::{self, BufWriter, Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Format, Reader};
use oleaph_wal::disk::Sheet;
use oleaph_wal::{Apart, At as _};

use crate::page::{Bytes, PAGE, ZEROS, checksum};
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
    file: Apart,
    path: PathBuf,
    count: u64,
}

impl Base {
    /// The same, put in its place at `path` since it was opened.
    pub(crate) fn placed(self, path: PathBuf) -> Self {
        Self { path, ..self }
    }

    /// Opens the base at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let file = Apart::open(path)?;
        let mut header = vec![0; PAGE];
        file.get()?.read_exact_at(&mut header, 0)?;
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
        let page = self.held(id).inspect_err(|error| error.note(&self.path))?;
        Ok(Some(page))
    }

    /// Page `id`, which the base holds.
    fn held(&self, id: PageId) -> Result<Bytes, PagesError> {
        let mut page = [0; PAGE];
        self.file
            .get()?
            .read_exact_at(&mut page, pages(id.get().saturating_add(1))?)?;
        let mut crc = [0; 4];
        let sums = pages(self.count.saturating_add(1))?;
        let sum_at = sums
            .checked_add(id.get().checked_mul(4).ok_or_else(too_large)?)
            .ok_or_else(too_large)?;
        self.file.get()?.read_exact_at(&mut crc, sum_at)?;
        if checksum(&page) != u32::from_le_bytes(crc) {
            return Err(PagesError::Damaged {
                path: self.path.clone(),
                page: id,
            });
        }
        Ok(page)
    }

    /// Writes to `out` a base of the pages below `count` as `base` and
    /// `overlays` over it, oldest first, hold them. The runs of pages no
    /// overlay holds are at the same offsets in both bases, and are
    /// copied by the file system, which may share them rather than copy
    /// them; their checksums are carried over.
    pub(crate) fn fold(
        out: &mut Sheet<'_>,
        count: u64,
        base: Option<&Self>,
        overlays: &[&Overlay],
    ) -> Result<(), PagesError> {
        let newest = newest(overlays);
        let header = BASE.write(Vec::new(), |body| body.write_all(&count.to_le_bytes()))?;
        write_padded(out, &header)?;
        let mut folding = Folding {
            sums: match base {
                Some(base) => base.sums()?,
                None => Vec::new(),
            },
            base,
            out,
            folded: Vec::new(),
        };
        let mut next = 0_u64;
        for (&page, &(layer, position)) in newest.range(..PageId::new(count)) {
            folding.copy(next, page.get())?;
            let overlay = overlays.get(layer).ok_or(PagesError::Stale)?;
            let (bytes, crc) = overlay.at(position)?.ok_or(PagesError::Stale)?;
            folding.out.write_all(&bytes)?;
            folding.folded.extend_from_slice(&crc.to_le_bytes());
            next = page.get().saturating_add(1);
        }
        folding.copy(next, count)?;
        folding.out.write_all(&folding.folded)?;
        folding.out.flush()?;
        Ok(())
    }

    /// The checksums of its pages, in order, as the file holds them.
    fn sums(&self) -> Result<Vec<u8>, PagesError> {
        let len = self.count.checked_mul(4).ok_or_else(too_large)?;
        let mut sums = vec![0; usize::try_from(len).map_err(|_| too_large())?];
        self.file
            .get()?
            .read_exact_at(&mut sums, pages(self.count.saturating_add(1))?)?;
        Ok(sums)
    }
}

/// A base being folded into a new one.
struct Folding<'f, 's> {
    out: &'f mut Sheet<'s>,
    base: Option<&'f Base>,
    /// The checksums of the base's pages.
    sums: Vec<u8>,
    /// The checksums of the pages written.
    folded: Vec<u8>,
}

impl Folding<'_, '_> {
    /// Writes the pages from `from` up to `to` as the base holds them,
    /// copied by the file system, and zeros past its end, with their
    /// checksums.
    fn copy(&mut self, from: u64, to: u64) -> Result<(), PagesError> {
        if from >= to {
            return Ok(());
        }
        let held = self.base.map_or(from, |base| base.count.clamp(from, to));
        if let Some(base) = self.base.filter(|_| held > from) {
            let mut source = base.file.get()?;
            let _at: u64 = source.seek(SeekFrom::Start(pages(from.saturating_add(1))?))?;
            let len = pages(held.saturating_sub(from))?;
            self.out.copy(source, len)?;
            let start = usize::try_from(from.saturating_mul(4)).map_err(|_| too_large())?;
            let end = usize::try_from(held.saturating_mul(4)).map_err(|_| too_large())?;
            let sums = self.sums.get(start..end).ok_or(PagesError::Stale)?;
            self.folded.extend_from_slice(sums);
        }
        let zeros = to.saturating_sub(held);
        let _written: u64 = io::copy(&mut io::repeat(0).take(pages(zeros)?), self.out)?;
        let zero_sum = checksum(&ZEROS).to_le_bytes();
        for _ in 0..zeros {
            self.folded.extend_from_slice(&zero_sum);
        }
        Ok(())
    }
}

/// An overlay file: the pages one checkpoint changed.
#[derive(Debug)]
pub(crate) struct Overlay {
    file: Apart,
    path: PathBuf,
    /// Where its pages start.
    start: u64,
    /// Its pages, ascending, each with its checksum.
    index: Vec<(PageId, u32)>,
}

impl Overlay {
    /// The same, put in its place at `path` since it was opened.
    pub(crate) fn placed(self, path: PathBuf) -> Self {
        Self { path, ..self }
    }

    /// Opens the overlay at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let file = Apart::open(path)?;
        let mut lead = [0; LEAD];
        file.get()?.read_exact_at(&mut lead, 0)?;
        let count = header_lead(&lead, path)?;
        let framed_len = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(ENTRY))
            .and_then(|entries| entries.checked_add(TRAILER))
            .and_then(|tail| tail.checked_add(LEAD))
            .ok_or_else(too_large)?;
        let mut framed = vec![0; framed_len];
        file.get()?.read_exact_at(&mut framed, 0)?;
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
        Ok(self.at(position)?.map(|(page, _)| page))
    }

    /// The page at `position` among those it holds, ascending, with its
    /// checksum, if it holds that many.
    fn at(&self, position: usize) -> Result<Option<(Bytes, u32)>, PagesError> {
        let Some(&(id, crc)) = self.index.get(position) else {
            return Ok(None);
        };
        let read = self.held(position, (id, crc));
        let page = read.inspect_err(|error| error.note(&self.path))?;
        Ok(Some((page, crc)))
    }

    /// Page `id` at `position`, whose checksum is `crc`.
    fn held(&self, position: usize, (id, crc): (PageId, u32)) -> Result<Bytes, PagesError> {
        let mut page = [0; PAGE];
        let at = self
            .start
            .checked_add(pages(u64::try_from(position).map_err(|_| too_large())?)?)
            .ok_or_else(too_large)?;
        self.file.get()?.read_exact_at(&mut page, at)?;
        if checksum(&page) != crc {
            return Err(PagesError::Damaged {
                path: self.path.clone(),
                page: id,
            });
        }
        Ok(page)
    }

    /// One past the highest page it holds: 0 when it holds none.
    pub(crate) fn end(&self) -> u64 {
        self.index
            .last()
            .map_or(0, |(page, _)| page.get().saturating_add(1))
    }

    /// How many pages it holds.
    pub(crate) fn count(&self) -> u64 {
        u64::try_from(self.index.len()).unwrap_or(u64::MAX)
    }

    /// Writes an overlay of `changed`, ascending, to `out`.
    pub(crate) fn write(
        out: &mut Sheet<'_>,
        changed: impl Iterator<Item = (PageId, Bytes)> + Clone,
    ) -> Result<(), PagesError> {
        let index: Vec<(PageId, u32)> = changed
            .clone()
            .map(|(page, bytes)| (page, checksum(&bytes)))
            .collect();
        write_overlay(out, &index, changed.map(|(_, bytes)| Ok(bytes)))
    }

    /// Writes one overlay of `squashed`, oldest first, to `out`: each
    /// page as the newest of them that holds it holds it.
    pub(crate) fn squash(out: &mut Sheet<'_>, squashed: &[&Self]) -> Result<(), PagesError> {
        let newest = newest(squashed);
        let held = |&(layer, position): &(usize, usize)| {
            squashed
                .get(layer)
                .and_then(|overlay| Some((*overlay, overlay.index.get(position)?)))
        };
        let index: Vec<(PageId, u32)> = newest
            .values()
            .filter_map(held)
            .map(|(_, &entry)| entry)
            .collect();
        let pages = newest
            .values()
            .filter_map(held)
            .map(|(overlay, &(page, _))| overlay.read(page)?.ok_or(PagesError::Stale));
        write_overlay(out, &index, pages)
    }
}

/// Where each page `overlays`, oldest first, hold is newest: by the
/// overlay's position in them, and the page's in the overlay.
fn newest(overlays: &[&Overlay]) -> BTreeMap<PageId, (usize, usize)> {
    let mut newest = BTreeMap::new();
    for (layer, overlay) in overlays.iter().enumerate() {
        for (position, (page, _)) in overlay.index.iter().enumerate() {
            let _older = newest.insert(*page, (layer, position));
        }
    }
    newest
}

/// Writes an overlay to `out` of the pages `index` names, ascending, with
/// their checksums, and then `pages`, in the same order.
fn write_overlay(
    out: &mut Sheet<'_>,
    index: &[(PageId, u32)],
    pages: impl Iterator<Item = Result<Bytes, PagesError>>,
) -> Result<(), PagesError> {
    let mut out = BufWriter::new(out);
    let count = u64::try_from(index.len()).map_err(|_| too_large())?;
    let header = OVERLAY.write(Vec::new(), |body| {
        body.write_all(&count.to_le_bytes())?;
        for (page, crc) in index {
            body.write_all(&page.get().to_le_bytes())?;
            body.write_all(&crc.to_le_bytes())?;
        }
        Ok(())
    })?;
    write_padded(&mut out, &header)?;
    for page in pages {
        out.write_all(&page?)?;
    }
    out.flush()?;
    Ok(())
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
