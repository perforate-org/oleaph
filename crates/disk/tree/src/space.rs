//! The pages the tree is made of: its head on page 0, the pages it uses,
//! and the free ones it can use again.

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_pages::{Freezing, Merged, Merging, PAGE, PageId, Pages, PagesError, Pinned, Written};

use crate::TreeError;

/// The head page: `len u32 | framed`, where the framed body is
/// `root u64 | free u64 | next u64 | count u64 | bytes u64`.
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
}

impl Kind {
    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Leaf => 1,
            Self::Branch => 2,
            Self::Overflow => 3,
            Self::Free => 4,
        }
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Leaf),
            2 => Ok(Self::Branch),
            3 => Ok(Self::Overflow),
            4 => Ok(Self::Free),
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
    /// How many entries the tree holds.
    count: u64,
    /// How many bytes their keys and values hold, together.
    bytes: u64,
}

/// Where the tree reads its pages from: its store as it changes, or a
/// checkpoint of it held as it was.
pub(crate) trait Source: std::fmt::Debug {
    /// Page `id`'s bytes.
    fn page(&self, id: PageId) -> Result<Cow<'_, Bytes>, TreeError>;

    /// The root node.
    fn top(&self) -> PageId;
}

impl Source for Space {
    fn page(&self, id: PageId) -> Result<Cow<'_, Bytes>, TreeError> {
        self.read(id)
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
        let first = pinned.read(HEAD_PAGE)?;
        if first.iter().all(|&byte| byte == 0) {
            return Ok(None);
        }
        let head = decode_head(&first).map_err(TreeError::damaged(HEAD_PAGE))?;
        Ok(Some(Self { pinned, head }))
    }

    pub(crate) const fn count(&self) -> u64 {
        self.head.count
    }

    pub(crate) const fn bytes(&self) -> u64 {
        self.head.bytes
    }

    /// The owner's bytes of the checkpoint.
    pub(crate) fn meta(&self) -> &[u8] {
        self.pinned.checkpoint().meta()
    }
}

impl Source for Held {
    fn page(&self, id: PageId) -> Result<Cow<'_, Bytes>, TreeError> {
        Ok(self.pinned.read(id)?)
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
}

impl Space {
    /// The tree in `pages`, or a new one when page 0 was never written,
    /// whose root page holds `root`.
    pub(crate) fn open(pages: Pages, root: &[u8]) -> Result<Self, TreeError> {
        let first = pages.read(HEAD_PAGE)?;
        if first.iter().all(|&byte| byte == 0) {
            let head = Head {
                root: PageId::new(1),
                free: 0,
                next: 2,
                count: 0,
                bytes: 0,
            };
            let mut space = Self {
                pages,
                head,
                written: head,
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
        self.pages.checkpointed()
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

    pub(crate) const fn count(&self) -> u64 {
        self.head.count
    }

    pub(crate) const fn bytes(&self) -> u64 {
        self.head.bytes
    }

    /// Counts an entry that came or went, or a value that changed, and
    /// the bytes it brought or took.
    pub(crate) const fn recount(&mut self, change: Count) {
        let head = &mut self.head;
        match change {
            Count::Added(bytes) => {
                head.count = head.count.saturating_add(1);
                head.bytes = head.bytes.saturating_add(bytes);
            }
            Count::Removed(bytes) => {
                head.count = head.count.saturating_sub(1);
                head.bytes = head.bytes.saturating_sub(bytes);
            }
            Count::Replaced { was, now } => {
                head.bytes = head.bytes.saturating_sub(was).saturating_add(now);
            }
        }
    }

    /// Page `id`'s bytes.
    pub(crate) fn read(&self, id: PageId) -> Result<Cow<'_, Bytes>, TreeError> {
        Ok(self.pages.read(id)?)
    }

    /// Writes `bytes` to page `id`, and zeros after them.
    pub(crate) fn overwrite(&mut self, id: PageId, bytes: &[u8]) -> Result<(), TreeError> {
        if bytes.len() > PAGE {
            return Err(TreeError::Overfull(id));
        }
        let page = self.pages.write(id)?;
        page.fill(0);
        for (to, from) in page.iter_mut().zip(bytes) {
            *to = *from;
        }
        Ok(())
    }

    /// A page to use: a free one, or one never used.
    pub(crate) fn allocate(&mut self) -> Result<PageId, TreeError> {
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
                for part in [
                    head.root.get(),
                    head.free,
                    head.next,
                    head.count,
                    head.bytes,
                ] {
                    out.write_all(&part.to_le_bytes())?;
                }
                Ok(())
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

/// An entry that came, of so many bytes of key and value; one that went;
/// or a value that changed its length.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Count {
    Added(u64),
    Removed(u64),
    Replaced { was: u64, now: u64 },
}

/// The head in page 0's bytes.
fn decode_head(page: &Bytes) -> Result<Head, DecodeError> {
    let framed = Reader::new(page).bytes()?;
    let mut reader = HEAD.read(framed)?;
    let head = Head {
        root: PageId::new(reader.read()?),
        free: reader.read()?,
        next: reader.read()?,
        count: reader.read()?,
        bytes: reader.read()?,
    };
    reader.finish()?;
    let used = 1..head.next;
    if !used.contains(&head.root.get()) || (head.free != 0 && !used.contains(&head.free)) {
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

    /// Makes `written` the newest checkpoint; see [`Pages::install`].
    ///
    /// # Errors
    ///
    /// As [`Pages::install`].
    pub fn install(&mut self, written: Written) -> Result<(), PagesError> {
        self.0.pages.install(written)
    }

    /// A merge of the store's files, once enough piled up; see
    /// [`Pages::merging`].
    pub fn merging(&mut self) -> Option<Merging> {
        self.0.pages.merging()
    }

    /// Installs a merge; see [`Pages::install_merge`].
    ///
    /// # Errors
    ///
    /// As [`Pages::install_merge`].
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), PagesError> {
        self.0.pages.install_merge(merged)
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
                for part in [root, free, next, 0, 0] {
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
                    Space::open(headed(dir.path(), fields), &[]),
                    Err(TreeError::Damaged { page, .. }) if page == PageId::new(0)
                ),
                "{why}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Space::open(headed(dir.path(), [2, 1, 3]), &[]).is_ok(),
            "in range"
        );
    }
}
