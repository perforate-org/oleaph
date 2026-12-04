//! The pages the tree is made of: its head on page 0, the pages it uses,
//! and the free ones it can use again.

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_pages::{PAGE, PageId, Pages};

use crate::TreeError;

/// The head page: `len u32 | framed`, where the framed body is
/// `root u64 | free u64 | next u64 | count u64`.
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
#[derive(Debug, Clone, Copy)]
struct Head {
    /// The root node.
    root: PageId,
    /// The first free page, or 0 when none is.
    free: u64,
    /// The first page never used.
    next: u64,
    /// How many entries the tree holds.
    count: u64,
}

/// The tree's pages.
#[derive(Debug)]
pub(crate) struct Space {
    pages: Pages,
    head: Head,
}

impl Space {
    /// The tree in `pages`, or a new one when page 0 was never written,
    /// whose root page holds `root`.
    pub(crate) fn open(pages: Pages, root: &[u8]) -> Result<Self, TreeError> {
        let first = pages.read(HEAD_PAGE)?;
        if first.iter().all(|&byte| byte == 0) {
            let mut space = Self {
                pages,
                head: Head {
                    root: PageId::new(1),
                    free: 0,
                    next: 2,
                    count: 0,
                },
            };
            space.overwrite(PageId::new(1), root)?;
            space.save()?;
            return Ok(space);
        }
        let head = decode_head(&first).map_err(TreeError::damaged(HEAD_PAGE))?;
        Ok(Self { pages, head })
    }

    pub(crate) fn into_pages(self) -> Pages {
        self.pages
    }

    pub(crate) const fn root(&self) -> PageId {
        self.head.root
    }

    pub(crate) fn set_root(&mut self, root: PageId) -> Result<(), TreeError> {
        self.head.root = root;
        self.save()
    }

    pub(crate) const fn count(&self) -> u64 {
        self.head.count
    }

    /// Counts one entry more, or one fewer.
    pub(crate) fn recount(&mut self, change: Count) -> Result<(), TreeError> {
        self.head.count = match change {
            Count::Added => self.head.count.saturating_add(1),
            Count::Removed => self.head.count.saturating_sub(1),
        };
        self.save()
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
        self.save()?;
        Ok(id)
    }

    /// Gives page `id` back, to use again.
    pub(crate) fn release(&mut self, id: PageId) -> Result<(), TreeError> {
        let mut bytes = vec![Kind::Free.tag()];
        bytes.extend_from_slice(&self.head.free.to_le_bytes());
        self.overwrite(id, &bytes)?;
        self.head.free = id.get();
        self.save()
    }

    /// Writes the head to page 0.
    fn save(&mut self) -> Result<(), TreeError> {
        let head = self.head;
        let bytes = HEAD
            .write(Vec::new(), |out| {
                for part in [head.root.get(), head.free, head.next, head.count] {
                    out.write_all(&part.to_le_bytes())?;
                }
                Ok(())
            })
            .map_err(oleaph_pages::PagesError::Io)?;
        let mut page = Vec::new();
        put_bytes(&mut page, &bytes).map_err(oleaph_pages::PagesError::Io)?;
        self.overwrite(HEAD_PAGE, &page)
    }
}

/// One entry more, or one fewer.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Count {
    Added,
    Removed,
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
    };
    reader.finish()?;
    let used = 1..head.next;
    if !used.contains(&head.root.get()) || (head.free != 0 && !used.contains(&head.free)) {
        return Err(DecodeError::Invalid);
    }
    Ok(head)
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
                for part in [root, free, next, 0] {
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
