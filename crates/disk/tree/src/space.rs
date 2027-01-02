//! The pages the tree is made of: its head on page 0, the pages it uses,
//! and the free ones it can use again.
//!
//! Free pages are of two kinds. A page given back alone is put on the
//! free list, a chain through the free pages themselves. A part of the
//! tree let go whole, as a cut lets go of half of it, is put on the drop
//! stack by the page it starts from, unread and unwritten: when a page
//! is wanted and none is on the free list, the page on top of the stack
//! is taken, and the pages it leads to, which the tree names, go on the
//! stack in its place. So letting go of a part of any size costs a page
//! write or so, and its pages are read one at a time as they are used
//! again.

use std::mem;
use std::path::Path;

use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_pages::{
    Checkpoint, Freezing, Install, Listed, Listing, Merged, Merging, PAGE, Page, PageId, Pages,
    PagesError, Pinned, Replaced, Written,
};

use crate::TreeError;
use crate::tally::{Count, Tally};

/// The head page: `len u32 | framed`, where the framed body is
/// `root u64 | free u64 | next u64 | tally | dropped u64`.
const HEAD: Format = Format::new(*b"OLTR", 1);

/// The page the head lives on.
const HEAD_PAGE: PageId = PageId::new(0);

/// A page's bytes.
pub(crate) type Bytes = [u8; PAGE];

/// What a page of the tree holds; its first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Leaf,
    Branch,
    Overflow,
    Free,
    /// A page of the drop stack:
    /// `tag u8 | next u64 | count u16 | page u64 * count`, the page under
    /// it next, 0 at the bottom.
    Dropped,
}

impl Kind {
    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Leaf => 1,
            Self::Branch => 2,
            Self::Overflow => 3,
            Self::Free => 4,
            Self::Dropped => 5,
        }
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Leaf),
            2 => Ok(Self::Branch),
            3 => Ok(Self::Overflow),
            4 => Ok(Self::Free),
            5 => Ok(Self::Dropped),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// What the head page records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Head {
    /// The root node.
    root: PageId,
    /// The first free page, or 0 when none is.
    free: u64,
    /// The first page never used.
    next: u64,
    /// How many entries the tree holds, and their bytes.
    tally: Tally,
    /// The top page of the drop stack, or 0 when it is empty.
    dropped: u64,
}

/// The pages a page of the tree leads to, which go on the drop stack when
/// it is taken from it: what the tree tells its space, which does not
/// know what its pages hold.
pub(crate) type Leads = fn(&Bytes) -> Result<Vec<PageId>, DecodeError>;

/// How many pages a page of the drop stack holds.
const DROPPED: usize = (PAGE - DROPPED_HEAD) >> 3;
/// The bytes of a page of the drop stack before its pages.
const DROPPED_HEAD: usize = size_of::<u8>() + size_of::<u64>() + size_of::<u16>();

/// Where the tree reads its pages from: its store as it changes, or a
/// checkpoint of it held as it was.
pub(crate) trait Source: std::fmt::Debug {
    /// Page `id`'s bytes.
    fn page(&self, id: PageId) -> Result<Page<'_>, TreeError>;

    /// Has the system read the pages `ids` while the caller goes on: it reads
    /// them next.
    fn foretell(&self, ids: &[PageId]);

    /// The root node.
    fn top(&self) -> PageId;
}

impl Source for Space {
    fn page(&self, id: PageId) -> Result<Page<'_>, TreeError> {
        self.read(id)
    }

    fn foretell(&self, ids: &[PageId]) {
        let _bytes = self.pages.foretell(ids.iter().copied());
    }

    fn top(&self) -> PageId {
        self.root()
    }
}

/// The tree's pages as a checkpoint of its store holds them.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    pinned: Pinned,
    head: Head,
}

impl Held {
    /// The tree in `pinned`: `None` when the checkpoint holds no tree,
    /// as a store's before its first checkpoint does not.
    pub(crate) fn open(pinned: Pinned) -> Result<Option<Self>, TreeError> {
        // A fork's checkpoint is its parent's until it takes its own.
        if pinned.checkpoint().seq() == 0 {
            return Ok(None);
        }
        let first = pinned.read(HEAD_PAGE)?;
        if first.iter().all(|&byte| byte == 0) {
            return Ok(None);
        }
        let head = decode_head(&first).map_err(TreeError::damaged(HEAD_PAGE))?;
        Ok(Some(Self { pinned, head }))
    }

    pub(crate) const fn tally(&self) -> Tally {
        self.head.tally
    }

    /// The owner's bytes of the checkpoint.
    pub(crate) fn meta(&self) -> &[u8] {
        self.pinned.checkpoint().meta()
    }
}

impl Source for Held {
    fn page(&self, id: PageId) -> Result<Page<'_>, TreeError> {
        Ok(self.pinned.read(id)?)
    }

    fn foretell(&self, ids: &[PageId]) {
        let _bytes = self.pinned.foretell(ids.iter().copied());
    }

    fn top(&self) -> PageId {
        self.head.root
    }
}

/// The tree's pages.
///
/// The head changes with nearly every change to the tree, so it is
/// written to page 0 only when the pages leave the tree's hands: when
/// they are frozen for a checkpoint, or given back.
#[derive(Debug)]
pub(crate) struct Space {
    pages: Pages,
    head: Head,
    /// The head page 0 holds.
    written: Head,
    leads: Leads,
}

impl Space {
    /// The tree in `pages`, or a new one when page 0 was never written,
    /// whose root page holds `root`.
    pub(crate) fn open(pages: Pages, root: &[u8], leads: Leads) -> Result<Self, TreeError> {
        let first = pages.read(HEAD_PAGE)?;
        if first.iter().all(|&byte| byte == 0) {
            let head = Head {
                root: PageId::new(1),
                free: 0,
                next: 2,
                tally: Tally::ZERO,
                dropped: 0,
            };
            let mut space = Self {
                pages,
                head,
                written: head,
                leads,
            };
            space.overwrite(PageId::new(1), root)?;
            space.write_head()?;
            return Ok(space);
        }
        let head = decode_head(&first).map_err(TreeError::damaged(HEAD_PAGE))?;
        Ok(Self {
            pages,
            head,
            written: head,
            leads,
        })
    }

    /// A space in `into` that holds what this one holds now, and goes on
    /// apart from it; see [`Pages::fork`].
    pub(crate) fn fork(&self, into: Pages) -> Result<Self, TreeError> {
        let mut space = Self {
            pages: self.pages.fork(into)?,
            head: self.head,
            written: self.written,
            leads: self.leads,
        };
        space.write_head()?;
        Ok(space)
    }

    /// A copy that shares its pages, in memory alone; see
    /// [`Pages::share`].
    pub(crate) fn share(&self) -> Self {
        Self {
            pages: self.pages.share(),
            ..*self
        }
    }

    /// Takes over the pages of `copy`; see [`Pages::take_over`].
    pub(crate) fn take_over(&mut self, copy: Self) -> Result<Self, PagesError> {
        Ok(Self {
            pages: self.pages.take_over(copy.pages)?,
            head: mem::replace(&mut self.head, copy.head),
            written: mem::replace(&mut self.written, copy.written),
            leads: copy.leads,
        })
    }

    /// The pages, their head written.
    pub(crate) fn into_pages(mut self) -> Result<Pages, PagesError> {
        self.save()?;
        Ok(self.pages)
    }

    /// The checkpoints of the store, which change no page of the tree.
    pub(crate) const fn checkpoints(&mut self) -> Checkpoints<'_> {
        Checkpoints(self)
    }

    /// The owner's bytes of the store's newest checkpoint, if it has one.
    pub(crate) fn checkpointed(&self) -> Option<&[u8]> {
        self.pages.checkpoint().map(Checkpoint::meta)
    }

    /// The tree as the store's newest checkpoint holds it.
    pub(crate) fn held(&self) -> Result<Option<Held>, TreeError> {
        Held::open(self.pages.pinned())
    }

    pub(crate) const fn root(&self) -> PageId {
        self.head.root
    }

    pub(crate) const fn set_root(&mut self, root: PageId) {
        self.head.root = root;
    }

    pub(crate) const fn tally(&self) -> Tally {
        self.head.tally
    }

    /// Sets the tally of the whole tree, which a cut changed.
    pub(crate) const fn set_tally(&mut self, tally: Tally) {
        self.head.tally = tally;
    }

    /// Counts an entry that came or went, or a value that changed, and
    /// the bytes it brought or took.
    pub(crate) const fn recount(&mut self, change: Count) {
        self.head.tally = self.head.tally.recount(change);
    }

    /// Page `id`'s bytes.
    pub(crate) fn read(&self, id: PageId) -> Result<Page<'_>, TreeError> {
        Ok(self.pages.read(id)?)
    }

    /// Writes `bytes` to page `id`, and zeros after them.
    pub(crate) fn overwrite(&mut self, id: PageId, bytes: &[u8]) -> Result<(), TreeError> {
        let mut page = Box::new([0; PAGE]);
        let start = page.get_mut(..bytes.len()).ok_or(TreeError::Overfull(id))?;
        start.copy_from_slice(bytes);
        self.pages.replace(id, page);
        Ok(())
    }

    /// Writes `bytes` over page `id`'s from byte `at` on.
    pub(crate) fn patch(&mut self, id: PageId, at: usize, bytes: &[u8]) -> Result<(), TreeError> {
        let page = self.pages.write(id)?;
        let to = at
            .checked_add(bytes.len())
            .and_then(|end| page.get_mut(at..end))
            .ok_or(TreeError::Overfull(id))?;
        to.copy_from_slice(bytes);
        Ok(())
    }

    /// How many bytes of pages read from files are kept in memory.
    pub(crate) fn cached(&self) -> u64 {
        self.pages.cached()
    }

    /// Keeps no more than `most` bytes of them from now on.
    pub(crate) fn cache_at_most(&mut self, most: u64) {
        self.pages.cache_at_most(most);
    }

    /// A page to use: one from the free list, else one from the drop
    /// stack, else one never used.
    pub(crate) fn allocate(&mut self) -> Result<PageId, TreeError> {
        if self.head.free == 0
            && let Some(id) = self.undrop()?
        {
            return Ok(id);
        }
        self.allocate_unstacked()
    }

    /// The page on top of the drop stack, the pages it leads to put on
    /// the stack in its place: `None` when the stack is empty.
    fn undrop(&mut self) -> Result<Option<PageId>, TreeError> {
        let Some(top) = named(self.head.dropped) else {
            return Ok(None);
        };
        let (next, count) = self.stacked(top)?;
        let Some(last) = count.checked_sub(1) else {
            // An empty page of the stack is free itself.
            self.head.dropped = next;
            return Ok(Some(top));
        };
        let id = {
            let page = self.read(top)?;
            let at = DROPPED_HEAD.saturating_add(last.saturating_mul(size_of::<u64>()));
            let mut reader = Reader::new(page.get(at..).unwrap_or_default());
            named(reader.read().map_err(TreeError::damaged(top))?)
                .ok_or_else(|| TreeError::damaged(top)(DecodeError::Invalid))?
        };
        let last =
            u16::try_from(last).map_err(|_| TreeError::damaged(top)(DecodeError::Invalid))?;
        self.patch(
            top,
            size_of::<u8>().saturating_add(size_of::<u64>()),
            &last.to_le_bytes(),
        )?;
        let leads = {
            let page = self.read(id)?;
            (self.leads)(&page).map_err(TreeError::damaged(id))?
        };
        for lead in leads {
            self.drop_whole(lead)?;
        }
        Ok(Some(id))
    }

    /// The page under `top` on the drop stack, and how many pages `top`
    /// holds.
    fn stacked(&self, top: PageId) -> Result<(u64, usize), TreeError> {
        let page = self.read(top)?;
        let mut reader = Reader::new(&page[..]);
        let damaged = TreeError::damaged(top);
        if Kind::read(&mut reader).map_err(damaged)? != Kind::Dropped {
            return Err(TreeError::damaged(top)(DecodeError::Invalid));
        }
        let next: u64 = reader.read().map_err(TreeError::damaged(top))?;
        let count: u16 = reader.read().map_err(TreeError::damaged(top))?;
        let count = usize::from(count);
        if count > DROPPED {
            return Err(TreeError::damaged(top)(DecodeError::Invalid));
        }
        Ok((next, count))
    }

    /// Lets go of page `id` and every page it leads to, as a whole: it
    /// goes on the drop stack unread.
    pub(crate) fn drop_whole(&mut self, id: PageId) -> Result<(), TreeError> {
        if let Some(top) = named(self.head.dropped) {
            let (_, count) = self.stacked(top)?;
            if count < DROPPED {
                let at = DROPPED_HEAD.saturating_add(count.saturating_mul(size_of::<u64>()));
                self.patch(top, at, &id.get().to_le_bytes())?;
                let count = u16::try_from(count.saturating_add(1))
                    .map_err(|_| TreeError::damaged(top)(DecodeError::Invalid))?;
                return self.patch(
                    top,
                    size_of::<u8>().saturating_add(size_of::<u64>()),
                    &count.to_le_bytes(),
                );
            }
        }
        let top = self.allocate_unstacked()?;
        let mut bytes = vec![Kind::Dropped.tag()];
        bytes.extend_from_slice(&self.head.dropped.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&id.get().to_le_bytes());
        self.overwrite(top, &bytes)?;
        self.head.dropped = top.get();
        Ok(())
    }

    /// A page from the free list, or one never used.
    fn allocate_unstacked(&mut self) -> Result<PageId, TreeError> {
        let id = if self.head.free == 0 {
            let id = PageId::new(self.head.next);
            self.head.next = self.head.next.saturating_add(1);
            id
        } else {
            let id = PageId::new(self.head.free);
            let page = self.read(id)?;
            let mut reader = Reader::new(&page[..]);
            let kind = Kind::read(&mut reader).map_err(TreeError::damaged(id))?;
            if kind != Kind::Free {
                return Err(TreeError::damaged(id)(DecodeError::Tag(kind.tag())));
            }
            self.head.free = reader.read().map_err(TreeError::damaged(id))?;
            id
        };
        Ok(id)
    }

    /// Gives page `id` back, to use again.
    pub(crate) fn release(&mut self, id: PageId) -> Result<(), TreeError> {
        let mut bytes = vec![Kind::Free.tag()];
        bytes.extend_from_slice(&self.head.free.to_le_bytes());
        self.overwrite(id, &bytes)?;
        self.head.free = id.get();
        Ok(())
    }

    /// Writes the head to page 0, unless it holds it already.
    fn save(&mut self) -> Result<(), PagesError> {
        if self.head == self.written {
            return Ok(());
        }
        self.write_head()
    }

    /// Writes the head to page 0.
    fn write_head(&mut self) -> Result<(), PagesError> {
        let head = self.head;
        let bytes = HEAD
            .write(Vec::new(), |out| {
                for part in [head.root.get(), head.free, head.next] {
                    out.write_all(&part.to_le_bytes())?;
                }
                out.write_all(&head.tally.to_bytes())?;
                out.write_all(&head.dropped.to_le_bytes())
            })
            .map_err(PagesError::Io)?;
        let mut framed = Vec::new();
        put_bytes(&mut framed, &bytes).map_err(PagesError::Io)?;
        let page = self.pages.write(HEAD_PAGE)?;
        page.fill(0);
        for (to, from) in page.iter_mut().zip(framed) {
            *to = from;
        }
        self.written = head;
        Ok(())
    }
}

/// Page `number`, unless it is 0, which names none.
const fn named(number: u64) -> Option<PageId> {
    if number == 0 {
        None
    } else {
        Some(PageId::new(number))
    }
}

/// The head in page 0's bytes.
fn decode_head(page: &Bytes) -> Result<Head, DecodeError> {
    let framed = Reader::new(page).bytes()?;
    let mut reader = HEAD.read(framed)?;
    let head = Head {
        root: PageId::new(reader.read()?),
        free: reader.read()?,
        next: reader.read()?,
        tally: Tally::read(&mut reader)?,
        dropped: reader.read()?,
    };
    reader.finish()?;
    let used = 1..head.next;
    let names = |number: u64| number == 0 || used.contains(&number);
    if !used.contains(&head.root.get()) || !names(head.free) || !names(head.dropped) {
        return Err(DecodeError::Invalid);
    }
    Ok(head)
}

/// The checkpoints of a tree's store: what [`Tree::checkpoints`] lends.
/// They change no page of the tree, so the tree stays as it is.
///
/// [`Tree::checkpoints`]: crate::Tree::checkpoints
#[derive(Debug)]
pub struct Checkpoints<'t>(&'t mut Space);

impl Checkpoints<'_> {
    /// Sets the pages changed since the last freeze aside, the tree's
    /// head written among them, to be written as the next checkpoint with
    /// `meta`; see [`Pages::freeze`].
    ///
    /// # Errors
    ///
    /// When the head cannot be written.
    pub fn freeze(&mut self, meta: Vec<u8>) -> Result<Option<Freezing>, PagesError> {
        self.0.save()?;
        Ok(self.0.pages.freeze(meta))
    }

    /// Gives up the checkpoint last frozen, which could not be written; see
    /// [`Pages::thaw`].
    pub fn thaw(&mut self) {
        self.0.pages.thaw();
    }

    /// Goes on where the store's directory is now that `from` was moved to
    /// `to`; see [`Pages::moved`].
    pub fn moved(&mut self, from: &Path, to: &Path) {
        self.0.pages.moved(from, to);
    }

    /// Makes `written` the newest checkpoint; see [`Pages::adopt`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`] and [`Pages::adopt`].
    pub fn install(&mut self, written: Written) -> Result<(), PagesError> {
        let listing = self.0.pages.installing(Install::Checkpoint(written))?;
        self.0.pages.adopt(listing)
    }

    /// The list that makes `written` the newest checkpoint, to be written
    /// outside any lock on the store; see [`Pages::installing`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`].
    pub fn installing(&self, written: Written) -> Result<Listing, PagesError> {
        self.0.pages.installing(Install::Checkpoint(written))
    }

    /// The list that installs a merge; see [`Pages::installing`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`].
    pub fn merged(&self, merged: Merged) -> Result<Listing, PagesError> {
        self.0.pages.installing(Install::Merge(merged))
    }

    /// Goes by the files of such a list; see [`Pages::listed`].
    ///
    /// # Errors
    ///
    /// As [`Pages::listed`].
    pub fn listed(&mut self, listed: Listed) -> Result<Replaced, PagesError> {
        self.0.pages.listed(listed)
    }

    /// A merge of the store's files, once enough piled up; see
    /// [`Pages::merging`].
    pub fn merging(&mut self) -> Option<Merging> {
        self.0.pages.merging()
    }

    /// How far merges are behind; see [`Pages::strain`].
    #[must_use]
    pub fn strain(&self) -> u32 {
        self.0.pages.strain()
    }

    /// Installs a merge; see [`Pages::installing`].
    ///
    /// # Errors
    ///
    /// As [`Pages::installing`] and [`Pages::adopt`].
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), PagesError> {
        let listing = self.0.pages.installing(Install::Merge(merged))?;
        self.0.pages.adopt(listing)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::put_bytes;
    use oleaph_pages::{PageId, Pages};

    use super::{HEAD, HEAD_PAGE, Space};
    use crate::TreeError;

    /// A store whose head records `root`, `free` and `next`.
    fn headed(dir: &std::path::Path, [root, free, next]: [u64; 3]) -> Pages {
        let mut pages = Pages::open(dir).unwrap();
        let framed = HEAD
            .write(Vec::new(), |out| {
                for part in [root, free, next, 0, 0, 0, 0, 0] {
                    out.write_all(&part.to_le_bytes())?;
                }
                Ok(())
            })
            .unwrap();
        let mut bytes = Vec::new();
        put_bytes(&mut bytes, &framed).unwrap();
        let page = pages.write(HEAD_PAGE).unwrap();
        for (to, from) in page.iter_mut().zip(bytes) {
            *to = from;
        }
        pages
    }

    /// Pages dropped whole come back one at a time, more than a page of
    /// the drop stack holds, the pages of the stack too.
    #[test]
    fn dropped_pages_come_back_before_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let pages = Pages::open(dir.path()).unwrap();
        let mut space = Space::open(pages, &[], |_| Ok(Vec::new())).unwrap();
        let dropped: Vec<u64> = (0..2_u64 * 600)
            .map(|n| n + 2)
            .filter(|n| n % 2 == 0)
            .collect();
        // The pages are there, never used: their numbers are below the end.
        for _ in 0..1200 {
            let _new = space.allocate().unwrap();
        }
        for &id in &dropped {
            space.drop_whole(PageId::new(id)).unwrap();
        }
        let end = space.head.next;
        let mut back: Vec<u64> = (0..dropped.len() + 2)
            .map(|_| space.allocate().unwrap().get())
            .filter(|id| *id < 1202)
            .collect();
        back.sort_unstable();
        assert_eq!(back, dropped, "every dropped page, once");
        assert!(space.head.next <= end + 2, "and few new ones");
    }

    #[test]
    fn a_head_that_names_pages_past_its_end_is_damaged() {
        for (fields, why) in [
            ([5, 0, 3], "a root past the end"),
            ([0, 0, 3], "the head as the root"),
            ([1, 7, 3], "a free page past the end"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            assert!(
                matches!(
                    Space::open(headed(dir.path(), fields), &[], |_| Ok(Vec::new())),
                    Err(TreeError::Damaged { page, .. }) if page == PageId::new(0)
                ),
                "{why}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Space::open(headed(dir.path(), [2, 1, 3]), &[], |_| Ok(Vec::new())).is_ok(),
            "in range"
        );
    }
}
