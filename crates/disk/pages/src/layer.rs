//! The two kinds of checkpoint file, both written once and never again.
//!
//! Each starts with the [blocks](block) of its pages, one after another, and
//! tells at its end [where they are](table).
//!
//! A base holds every page from 0 up to its count, dense:
//!
//! ```text
//! the blocks, zero padded to a whole group
//! the groups
//! tail: "OLPB" framed: count u64
//! where the tail starts u64
//! ```
//!
//! An overlay holds only the pages one checkpoint changed:
//!
//! ```text
//! the blocks
//! tail: "OLPO" framed: count u64 | page u64 * count, ascending | the groups
//! where the tail starts u64
//! ```
//!
//! Both are read a page at a time. An overlay is open with its tail in memory;
//! a base, which may be as large as the disk, reads a group for each page.

mod block;
mod table;

use std::io::{self, BufWriter, Read as _, Seek as _, SeekFrom, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Format, Reader};
use oleaph_wal::disk::Sheet;
use oleaph_wal::{Apart, At as _};

use self::block::Packing;
use self::table::{GROUP, Group, Table, place, table_len};
use crate::page::{Bytes, ZEROS};
use crate::{PageId, PagesError};

const BASE: Format = Format::new(*b"OLPB", 1);
const OVERLAY: Format = Format::new(*b"OLPO", 1);

/// What says where the tail starts.
const START: u64 = 8;

/// How much is gathered before it is written.
const GATHERED: usize = 1 << 16;

/// An offset past the end of what a file can hold.
fn too_large() -> io::Error {
    io::Error::other("a checkpoint file would be larger than a file can be")
}

/// A checkpoint file, open.
#[derive(Debug)]
struct Blocks {
    file: Apart,
    path: PathBuf,
    /// Where its blocks end, at the latest.
    end: u64,
}

impl Blocks {
    /// The same, put in its place at `path` since it was opened.
    fn placed(self, path: PathBuf) -> Self {
        Self { path, ..self }
    }

    /// Opens the file at `path`, and reads what its tail, of `format`, holds
    /// with `read`, which is told where the tail starts.
    fn open<T>(
        path: &Path,
        format: Format,
        read: impl FnOnce(u64, Reader<'_>) -> Result<T, DecodeError>,
    ) -> Result<(Self, T), PagesError> {
        let file = Apart::open(path)?;
        let undecoded = |error| PagesError::Tail {
            path: path.to_path_buf(),
            error,
        };
        let len = file.get()?.metadata()?.len();
        let tail_end = len
            .checked_sub(START)
            .ok_or_else(|| undecoded(DecodeError::Truncated))?;
        let mut start = [0; 8];
        file.get()?.read_exact_at(&mut start, tail_end)?;
        let start = u64::from_le_bytes(start);
        let tail_len = tail_end
            .checked_sub(start)
            .ok_or_else(|| undecoded(DecodeError::Checksum))?;
        let mut tail = vec![0; usize::try_from(tail_len).map_err(|_| too_large())?];
        file.get()?.read_exact_at(&mut tail, start)?;
        let reader = format.read(&tail).map_err(undecoded)?;
        let held = read(start, reader).map_err(undecoded)?;
        let blocks = Self {
            file,
            path: path.to_path_buf(),
            end: start,
        };
        Ok((blocks, held))
    }

    /// The bytes of page `id`, which are where `block` says, as `take` takes
    /// them: damaged if that, or `take`, is `None`.
    fn read<T>(
        &self,
        id: PageId,
        block: Option<Range<u64>>,
        take: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<T, PagesError> {
        let damaged = || PagesError::Damaged {
            path: self.path.clone(),
            page: id,
        };
        let block = block.filter(|block| block.end <= self.end);
        let block = block.ok_or_else(damaged)?;
        let mut bytes = [0; block::LONGEST];
        let len = block.end.saturating_sub(block.start);
        let len = usize::try_from(len).map_err(|_| damaged())?;
        let bytes = bytes.get_mut(..len).ok_or_else(damaged)?;
        self.file.get()?.read_exact_at(bytes, block.start)?;
        take(bytes).ok_or_else(damaged)
    }

    /// Page `id`, whose block is where `block` says.
    fn page(&self, id: PageId, block: Option<Range<u64>>) -> Result<Bytes, PagesError> {
        if block.as_ref().is_some_and(Range::is_empty) {
            return Ok(ZEROS);
        }
        self.read(id, block, |bytes| block::unpack(id, bytes))
    }

    /// Has the system read its blocks at `range` while the caller goes on. That
    /// it cannot is for the read after to tell.
    fn foretell(&self, range: Range<u64>) {
        let _untold = self.file.get().and_then(|file| file.foretell(range));
    }

    /// Has whoever opens the file next know that a read of it failed so.
    fn note<T>(&self, read: Result<T, PagesError>) -> Result<T, PagesError> {
        read.inspect_err(|error| error.note(&self.path))
    }
}

/// A base file: every page below its count.
#[derive(Debug)]
pub(crate) struct Base {
    blocks: Blocks,
    count: u64,
    /// Where its groups start.
    groups: u64,
}

impl Base {
    /// The same, put in its place at `path` since it was opened.
    pub(crate) fn placed(self, path: PathBuf) -> Self {
        let blocks = self.blocks.placed(path);
        Self { blocks, ..self }
    }

    /// Opens the base at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let read = |start: u64, mut reader: Reader<'_>| {
            let count = reader.read()?;
            reader.finish()?;
            let groups = table_len(count).and_then(|len| start.checked_sub(len));
            Ok((count, groups.ok_or(DecodeError::Invalid)?))
        };
        let (blocks, (count, groups)) = Blocks::open(path, BASE, read)?;
        Ok(Self {
            blocks,
            count,
            groups,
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
        self.blocks.note(self.held(id)).map(Some)
    }

    /// Page `id`, which the base holds.
    fn held(&self, id: PageId) -> Result<Bytes, PagesError> {
        self.blocks.page(id, self.block(id)?)
    }

    /// Where the block of page `id` is, as [`Base::read`] finds it: `None`
    /// when it holds none, or tells of none.
    pub(crate) fn place(&self, id: PageId) -> Option<Range<u64>> {
        let held = id.get() < self.count;
        held.then(|| self.block(id).ok()).flatten().flatten()
    }

    /// Has the system read its blocks at `range` while the caller goes on.
    pub(crate) fn foretell(&self, range: Range<u64>) {
        self.blocks.foretell(range);
    }

    /// Where the block of page `id`, which the base holds, is: `None` when its
    /// group does not say.
    fn block(&self, id: PageId) -> Result<Option<Range<u64>>, PagesError> {
        let (_, slot) = place(id.get()).ok_or_else(too_large)?;
        let mut bytes = [0; GROUP];
        let file = self.blocks.file.get()?;
        let at = self.group(id).ok_or_else(too_large)?.start;
        file.read_exact_at(&mut bytes, at)?;
        let group = Group::read(&bytes).ok();
        Ok(group.and_then(|group| group.block(slot)))
    }

    /// Where the group that tells of page `id` is, if it holds that.
    pub(crate) fn group(&self, id: PageId) -> Option<Range<u64>> {
        let (number, _) = place(id.get()).filter(|_| id.get() < self.count)?;
        let len = u64::try_from(GROUP).ok()?;
        let start = self.groups.checked_add(number.checked_mul(len)?)?;
        Some(start..start.checked_add(len)?)
    }

    /// Its groups.
    fn table(&self) -> Result<Table, PagesError> {
        let len = self.blocks.end.saturating_sub(self.groups);
        let mut groups = vec![0; usize::try_from(len).map_err(|_| too_large())?];
        self.blocks
            .file
            .get()?
            .read_exact_at(&mut groups, self.groups)?;
        Table::read(&groups).map_err(|error| PagesError::Tail {
            path: self.blocks.path.clone(),
            error,
        })
    }

    /// Writes to `out` a base of the pages below `count` as `base` and
    /// `overlays` over it, oldest first, hold them. The runs of pages no
    /// overlay holds are copied by the file system, without a look at them.
    pub(crate) fn fold(
        out: &mut Sheet<'_>,
        count: u64,
        base: Option<&Self>,
        overlays: &[&Overlay],
    ) -> Result<(), PagesError> {
        let mut file = Writing::new(out);
        let base = base.map(|base| Ok::<_, PagesError>((base, base.table()?)));
        let base = base.transpose()?;
        let mut next = 0_u64;
        for newest in Newest::of(overlays) {
            let page = newest.id.get();
            if page >= count {
                break;
            }
            file.older(base.as_ref(), next..page)?;
            let overlay = newest.overlay;
            let held = overlay
                .blocks
                .page(newest.id, overlay.block(newest.position));
            let held = overlay.blocks.note(held)?;
            file.page(Packing::Close, newest.id, &held)?;
            next = page.saturating_add(1);
        }
        file.older(base.as_ref(), next..count)?;
        file.groups()?;
        file.finish(BASE, |tail| tail.write_all(&count.to_le_bytes()))
    }
}

/// An overlay file: the pages one checkpoint changed.
#[derive(Debug)]
pub(crate) struct Overlay {
    blocks: Blocks,
    /// Its pages, ascending.
    pages: Vec<PageId>,
    /// Where each is, in the same order.
    table: Table,
}

impl Overlay {
    /// The same, put in its place at `path` since it was opened.
    pub(crate) fn placed(self, path: PathBuf) -> Self {
        let blocks = self.blocks.placed(path);
        Self { blocks, ..self }
    }

    /// Opens the overlay at `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, PagesError> {
        let (blocks, (pages, table)) = Blocks::open(path, OVERLAY, |_, reader| listed(reader))?;
        Ok(Self {
            blocks,
            pages,
            table,
        })
    }

    /// Page `id`, if the overlay holds it.
    pub(crate) fn read(&self, id: PageId) -> Result<Option<Bytes>, PagesError> {
        let Ok(position) = self.pages.binary_search(&id) else {
            return Ok(None);
        };
        let page = self.blocks.page(id, self.block(position));
        self.blocks.note(page).map(Some)
    }

    /// Where the block of page `id` is, if it holds that.
    pub(crate) fn place(&self, id: PageId) -> Option<Range<u64>> {
        self.block(self.pages.binary_search(&id).ok()?)
    }

    /// Has the system read its blocks at `range` while the caller goes on.
    pub(crate) fn foretell(&self, range: Range<u64>) {
        self.blocks.foretell(range);
    }

    /// Where the block of the page at `position` among those it holds is.
    fn block(&self, position: usize) -> Option<Range<u64>> {
        self.table.block(u64::try_from(position).ok()?)
    }

    /// One past the highest page it holds: 0 when it holds none.
    pub(crate) fn end(&self) -> u64 {
        self.pages
            .last()
            .map_or(0, |page| page.get().saturating_add(1))
    }

    /// How many pages it holds.
    pub(crate) fn count(&self) -> u64 {
        u64::try_from(self.pages.len()).unwrap_or(u64::MAX)
    }

    /// Writes an overlay of `changed`, ascending, to `out`.
    pub(crate) fn write(
        out: &mut Sheet<'_>,
        changed: impl Iterator<Item = (PageId, Bytes)>,
    ) -> Result<(), PagesError> {
        let mut file = Writing::new(out);
        let mut pages = Vec::new();
        for (id, page) in changed {
            pages.push(id);
            file.page(Packing::Quick, id, &page)?;
        }
        file.overlay(&pages)
    }

    /// Writes one overlay of `squashed`, oldest first, to `out`: each
    /// page as the newest of them that holds it holds it.
    pub(crate) fn squash(out: &mut Sheet<'_>, squashed: &[&Self]) -> Result<(), PagesError> {
        let mut file = Writing::new(out);
        let mut pages = Vec::new();
        for newest in Newest::of(squashed) {
            pages.push(newest.id);
            file.take(&newest)?;
        }
        file.overlay(&pages)
    }
}

/// What the tail of an overlay holds: its pages, ascending, and where they are.
fn listed(mut reader: Reader<'_>) -> Result<(Vec<PageId>, Table), DecodeError> {
    let count: u64 = reader.read()?;
    let mut pages: Vec<PageId> = Vec::new();
    for _ in 0..count {
        let page = PageId::new(reader.read()?);
        if pages.last().is_some_and(|last| *last >= page) {
            return Err(DecodeError::Invalid);
        }
        pages.push(page);
    }
    pages.shrink_to_fit();
    let table = Table::read(reader.rest())?;
    Ok((pages, table))
}

/// The pages that overlays hold, ascending, each as the newest that holds it
/// does.
struct Newest<'o> {
    /// Each overlay, oldest first, with the position of its next page.
    left: Vec<(&'o Overlay, usize)>,
}

/// A page where it is newest.
struct Held<'o> {
    id: PageId,
    overlay: &'o Overlay,
    position: usize,
}

impl<'o> Newest<'o> {
    fn of(overlays: &[&'o Overlay]) -> Self {
        Self {
            left: overlays.iter().map(|overlay| (*overlay, 0)).collect(),
        }
    }
}

impl<'o> Iterator for Newest<'o> {
    type Item = Held<'o>;

    fn next(&mut self) -> Option<Held<'o>> {
        let next =
            |(overlay, position): &(&'o Overlay, usize)| overlay.pages.get(*position).copied();
        let id = self.left.iter().filter_map(next).min()?;
        let mut newest = None;
        for left in &mut self.left {
            if next(left) == Some(id) {
                let (overlay, position) = *left;
                newest = Some(Held {
                    id,
                    overlay,
                    position,
                });
                left.1 = position.saturating_add(1);
            }
        }
        newest
    }
}

/// A checkpoint file being written.
struct Writing<'f, 's> {
    out: BufWriter<&'f mut Sheet<'s>>,
    table: Table,
    /// How much is written.
    len: u64,
}

impl<'f, 's> Writing<'f, 's> {
    fn new(out: &'f mut Sheet<'s>) -> Self {
        Self {
            out: BufWriter::with_capacity(GATHERED, out),
            table: Table::default(),
            len: 0,
        }
    }

    /// Writes the block of the next page: an empty one for zeros.
    fn put(&mut self, block: &[u8]) -> io::Result<()> {
        self.out.write_all(block)?;
        self.follows(u64::try_from(block.len()).map_err(|_| too_large())?)
    }

    /// Writes the next page, `page`, which is numbered `id`.
    fn page(&mut self, packing: Packing, id: PageId, page: &Bytes) -> io::Result<()> {
        if *page == ZEROS {
            self.put(&[])
        } else {
            self.put(&packing.pack(id, page))
        }
    }

    /// Has the next page take the next `len` bytes.
    fn follows(&mut self, len: u64) -> io::Result<()> {
        self.len = self.len.checked_add(len).ok_or_else(too_large)?;
        self.table.push(len).ok_or_else(too_large)
    }

    /// Writes the block of `held` as the overlay has it.
    fn take(&mut self, held: &Held<'_>) -> Result<(), PagesError> {
        let Held {
            id,
            overlay,
            position,
        } = *held;
        let block = overlay.block(position);
        if block.as_ref().is_some_and(Range::is_empty) {
            return Ok(self.put(&[])?);
        }
        let blocks = &overlay.blocks;
        let read = blocks.read(id, block, |bytes| {
            block::is_whole(id, bytes).then(|| bytes.to_vec())
        });
        Ok(self.put(&blocks.note(read)?)?)
    }

    /// Writes the blocks of `pages` as `base`, with its groups, has them,
    /// copied by the file system, and zeros past its end.
    fn older(
        &mut self,
        base: Option<&(&Base, Table)>,
        pages: Range<u64>,
    ) -> Result<(), PagesError> {
        let mut pages = pages;
        if let Some((base, table)) = base {
            let held = pages.start..pages.end.min(base.count);
            self.copy((base, table), held.clone())?;
            pages.start = pages.start.max(held.end);
        }
        for _ in pages {
            self.put(&[])?;
        }
        Ok(())
    }

    /// Writes the blocks of `pages`, all of which `base` holds.
    fn copy(
        &mut self,
        (base, table): (&Base, &Table),
        pages: Range<u64>,
    ) -> Result<(), PagesError> {
        let mut run: Option<Range<u64>> = None;
        for page in pages {
            let block = table.block(page).filter(|block| {
                let follows = run.as_ref().is_none_or(|run| run.end == block.start);
                follows && block.end <= base.blocks.end
            });
            let block = block.ok_or_else(|| PagesError::Damaged {
                path: base.blocks.path.clone(),
                page: PageId::new(page),
            })?;
            self.follows(block.end.saturating_sub(block.start))?;
            let start = run.map_or(block.start, |run| run.start);
            run = Some(start..block.end);
        }
        let Some(run) = run else {
            return Ok(());
        };
        self.out.flush()?;
        let mut source = base.blocks.file.get()?;
        let _at: u64 = source.seek(SeekFrom::Start(run.start))?;
        self.out
            .get_mut()
            .copy(source, run.end.saturating_sub(run.start))?;
        Ok(())
    }

    /// Writes the groups, from where the first may start on.
    fn groups(&mut self) -> io::Result<()> {
        let group = u64::try_from(GROUP).map_err(|_| too_large())?;
        let padded = self
            .len
            .checked_next_multiple_of(group)
            .ok_or_else(too_large)?;
        let zeros = io::repeat(0).take(padded.saturating_sub(self.len));
        let _padded: u64 = io::copy(&mut { zeros }, &mut self.out)?;
        let groups = self.table.bytes();
        self.out.write_all(&groups)?;
        let len = u64::try_from(groups.len()).map_err(|_| too_large())?;
        self.len = padded.checked_add(len).ok_or_else(too_large)?;
        Ok(())
    }

    /// Ends the file with a tail of `format` that `body` writes.
    fn finish(
        mut self,
        format: Format,
        body: impl FnOnce(&mut dyn io::Write) -> io::Result<()>,
    ) -> Result<(), PagesError> {
        self.out.write_all(&format.write(Vec::new(), body)?)?;
        self.out.write_all(&self.len.to_le_bytes())?;
        self.out.flush()?;
        Ok(())
    }

    /// Ends an overlay of `pages`.
    fn overlay(self, pages: &[PageId]) -> Result<(), PagesError> {
        let count = u64::try_from(pages.len()).map_err(|_| too_large())?;
        let groups = self.table.bytes();
        self.finish(OVERLAY, |tail| {
            tail.write_all(&count.to_le_bytes())?;
            for page in pages {
                tail.write_all(&page.get().to_le_bytes())?;
            }
            tail.write_all(&groups)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use oleaph_codec::DecodeError;
    use oleaph_wal::disk::{self, Sheet};

    use super::table::GROUP;
    use super::{Base, Overlay};
    use crate::page::{Bytes, PAGE, ZEROS};
    use crate::{PageId, PagesError};

    /// A file in `dir` as `fill` writes it.
    fn file(
        dir: &Path,
        name: &str,
        fill: impl FnOnce(&mut Sheet<'_>) -> Result<(), PagesError>,
    ) -> PathBuf {
        let path = dir.join(name);
        disk::replace(dir, &path, ".tmp-", |sheet| {
            fill(sheet).unwrap();
            Ok(())
        })
        .unwrap();
        path
    }

    /// The overlay `name` of the pages `ids`, each full of `byte`.
    fn overlay(dir: &Path, name: &str, ids: &[u64], byte: u8) -> Overlay {
        let pages = ids.iter().map(|id| (PageId::new(*id), [byte; PAGE]));
        let path = file(dir, name, |sheet| Overlay::write(sheet, pages));
        Overlay::open(&path).unwrap()
    }

    /// The path of the base of `count` pages that `base` and `overlays` make.
    fn base(dir: &Path, count: u64, base: Option<&Base>, overlays: &[&Overlay]) -> PathBuf {
        let name = format!("{count}");
        file(dir, &name, |sheet| Base::fold(sheet, count, base, overlays))
    }

    /// Nothing is made of `base`, of 31 pages, which is damaged.
    fn folds_no_more(dir: &Path, base: &Base) {
        let _path = file(dir, "2", |sheet| {
            let folded = Base::fold(sheet, 31, Some(base), &[]);
            assert!(matches!(folded, Err(PagesError::Damaged { .. })));
            Ok(())
        });
    }

    fn page(base: &Base, id: u64) -> Option<Bytes> {
        base.read(PageId::new(id)).unwrap()
    }

    #[test]
    fn a_base_has_each_page_as_the_newest_does_and_zeros_between() {
        let dir = tempfile::tempdir().unwrap();
        let old = overlay(dir.path(), "1", &[1, 2, 40, 90], 1);
        let new = overlay(dir.path(), "2", &[2, 3], 2);
        let first = Base::open(&base(dir.path(), 91, None, &[&old, &new])).unwrap();
        let newest = overlay(dir.path(), "3", &[3, 100], 3);
        let second = Base::open(&base(dir.path(), 102, Some(&first), &[&newest])).unwrap();
        for (base, filled) in [
            (&first, &[(1, 1), (2, 2), (3, 2), (40, 1), (90, 1)][..]),
            (
                &second,
                &[(1, 1), (2, 2), (3, 3), (40, 1), (90, 1), (100, 3)],
            ),
        ] {
            for id in 0..base.count() {
                let byte = filled.iter().find(|(at, _)| *at == id);
                let wanted = byte.map_or(ZEROS, |(_, byte)| [*byte; PAGE]);
                assert_eq!(page(base, id), Some(wanted), "{id}");
            }
            assert_eq!(page(base, base.count()), None);
        }
    }

    #[test]
    fn pages_that_repeat_take_little_and_zeros_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let len = |path: &Path| std::fs::metadata(path).unwrap().len();
        let empty = len(&base(dir.path(), 56, None, &[]));
        assert!(empty < 200, "two groups and the tail: {empty}");
        let filled = overlay(dir.path(), "1", &(0..56).collect::<Vec<_>>(), 7);
        let filled = len(&base(dir.path(), 56, None, &[&filled]));
        assert!(filled < 56 * 40, "{filled} for 56 pages");
    }

    #[test]
    fn a_base_that_lost_a_group_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let held = overlay(dir.path(), "1", &[1, 30], 1);
        let path = base(dir.path(), 31, None, &[&held]);
        let whole = std::fs::read(&path).unwrap();
        let groups = usize::try_from(Base::open(&path).unwrap().groups).unwrap();
        let fails = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            let base = Base::open(&path).unwrap();
            for id in [0, 1] {
                let read = base.read(PageId::new(id));
                assert!(matches!(read, Err(PagesError::Damaged { .. })), "{id}");
            }
            assert_eq!(page(&base, 30), Some([1; PAGE]), "in the other group");
            folds_no_more(dir.path(), &base);
        };
        let mut lost = whole.clone();
        lost[groups..groups + GROUP].fill(0);
        fails(&lost);
        // Page 1 lies past the blocks, and page 0, which is zeros, nowhere.
        let mut past = whole.clone();
        past[groups + 7] = 1;
        std::fs::write(&path, &past).unwrap();
        let base = Base::open(&path).unwrap();
        let read = base.read(PageId::new(1));
        assert!(matches!(read, Err(PagesError::Damaged { .. })));
        folds_no_more(dir.path(), &base);
        // Those of the second group lie where the first has its own.
        let mut twice = whole;
        twice[groups + GROUP..groups + GROUP + 8].fill(0);
        std::fs::write(&path, &twice).unwrap();
        folds_no_more(dir.path(), &Base::open(&path).unwrap());
    }

    #[test]
    fn a_file_without_its_end_does_not_open() {
        let dir = tempfile::tempdir().unwrap();
        let held = overlay(dir.path(), "1", &[1], 1);
        let path = base(dir.path(), 2, None, &[&held]);
        let whole = std::fs::read(&path).unwrap();
        for len in [0, 7, whole.len() - 1] {
            std::fs::write(&path, &whole[..len]).unwrap();
            let opened = Base::open(&path).map(drop);
            assert!(matches!(opened, Err(PagesError::Tail { .. })), "{len}");
        }
        std::fs::write(&path, &whole).unwrap();
        let other = Overlay::open(&path).map(drop);
        assert!(
            matches!(
                other,
                Err(PagesError::Tail {
                    error: DecodeError::Magic,
                    ..
                })
            ),
            "a base is no overlay"
        );
    }
}
