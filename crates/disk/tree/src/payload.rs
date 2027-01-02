//! Keys and values in a node: the first bytes in the node itself, the
//! rest, if any, in a chain of overflow pages.

use std::borrow::Cow;
use std::cmp::Ordering;

use oleaph_codec::{DecodeError, Reader};
use oleaph_pages::{PAGE, PageId};

use crate::TreeError;
use crate::space::{Kind, Source, Space};

/// An overflow page: `kind u8 | next u64 (0 = last) | len u16 | bytes`.
const OVERFLOW_HEAD: usize = 1 + 8 + 2;

/// How many bytes an overflow page holds.
const OVERFLOW: usize = PAGE - OVERFLOW_HEAD;

/// How a payload is cut: how many of its bytes stay in the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
    /// A key: short enough that a node holds a few even when they are
    /// long.
    Key,
    /// A value.
    Value,
}

/// The most bytes of a key a node holds.
const KEY_INLINE: usize = 256;

/// The most bytes of a value a node holds: a value of 1 KiB and the few
/// bytes its owner adds stays whole.
const VALUE_INLINE: usize = 1080;

/// The most bytes a key and a value take in a leaf, each with its length
/// and a link to its overflow pages.
pub(crate) const MOST_ENTRY: usize =
    2 * (size_of::<u32>() + size_of::<u64>()) + KEY_INLINE + VALUE_INLINE;

impl Cut {
    /// How many of the `len` bytes of a payload stay in the node.
    ///
    /// A key keeps its first bytes, which order it, up to a limit. A
    /// value stays whole when it is short enough; else what stays is
    /// what is left over after whole overflow pages, when it is short
    /// enough, so the overflow pages are full; else nothing.
    fn inline(self, len: usize) -> usize {
        match self {
            Self::Key => len.min(KEY_INLINE),
            Self::Value => {
                if len <= VALUE_INLINE {
                    return len;
                }
                let left = len % OVERFLOW;
                if left <= VALUE_INLINE { left } else { 0 }
            }
        }
    }
}

/// A key or value as a node holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Payload {
    /// All of its length.
    len: u32,
    /// The bytes in the node: all of them, or the first [`Cut::inline`].
    inline: Vec<u8>,
    /// The first overflow page, when the bytes do not all fit.
    overflow: Option<PageId>,
}

impl Payload {
    /// The first of its overflow pages, if it has any.
    pub(crate) const fn first_overflow(&self) -> Option<PageId> {
        self.overflow
    }

    /// All of its length.
    pub(crate) fn len(&self) -> u64 {
        u64::from(self.len)
    }

    /// Stores `bytes`, writing what does not stay in the node to overflow
    /// pages.
    pub(crate) fn store(space: &mut Space, bytes: &[u8], cut: Cut) -> Result<Self, TreeError> {
        Self::store_over(space, bytes, (0, None), cut)
    }

    /// Stores `front` and after it the `more` bytes that the overflow pages
    /// from `rest` on hold already. The node takes its share of them out of
    /// `front` alone: see [`Payload::splice`].
    ///
    /// The page that is not full comes first, so that a front put in place
    /// of this one takes it along, and pages do not run low as fronts
    /// follow each other.
    fn store_over(
        space: &mut Space,
        front: &[u8],
        (more, rest): (usize, Option<PageId>),
        cut: Cut,
    ) -> Result<Self, TreeError> {
        let whole = front.len().saturating_add(more);
        let len = u32::try_from(whole).map_err(|_| TreeError::TooLong(whole))?;
        let (inline, paged) = front.split_at(cut.inline(whole).min(front.len()));
        let mut next = rest;
        for chunk in paged.rchunks(OVERFLOW) {
            let chunk_len =
                u16::try_from(chunk.len()).map_err(|_| TreeError::TooLong(chunk.len()))?;
            let mut page = vec![Kind::Overflow.tag()];
            page.extend_from_slice(&next.map_or(0, PageId::get).to_le_bytes());
            page.extend_from_slice(&chunk_len.to_le_bytes());
            page.extend_from_slice(chunk);
            let id = space.allocate()?;
            space.overwrite(id, &page)?;
            next = Some(id);
        }
        Ok(Self {
            len,
            inline: inline.to_vec(),
            overflow: next,
        })
    }

    /// It with `front` in place of the first `first` of its bytes, and the
    /// pages that are none of its own then, for the caller to release. It
    /// reads and writes no page past those bytes but the one they end in, or
    /// the few the node takes its share from.
    pub(crate) fn splice(
        &self,
        space: &mut Space,
        (first, front): (usize, Vec<u8>),
        cut: Cut,
    ) -> Result<(Self, Vec<PageId>), TreeError> {
        let mut chain = self.held().open();
        chain.reach(space, first)?;
        let mut front = front;
        let mut taken = first.min(chain.bytes.len());
        loop {
            front.extend_from_slice(chain.bytes.get(taken..).unwrap_or_default());
            taken = chain.bytes.len();
            let more = self.byte_len().saturating_sub(taken);
            if front.len() >= cut.inline(front.len().saturating_add(more)) {
                let spliced = Self::store_over(space, &front, (more, chain.next), cut)?;
                return Ok((spliced, chain.pages));
            }
            chain.reach(space, taken.saturating_add(1))?;
        }
    }

    /// `bytes` as a node holds them when what does not stay in the node
    /// starts at page `first`; the overflow pages are not written.
    #[cfg(test)]
    pub(crate) fn spilled(bytes: &[u8], cut: Cut, first: PageId) -> Self {
        let inline = bytes.get(..cut.inline(bytes.len())).unwrap_or(bytes);
        Self {
            len: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
            inline: inline.to_vec(),
            overflow: (bytes.len() > inline.len()).then_some(first),
        }
    }

    /// All of its bytes.
    pub(crate) fn load(&self, space: &(impl Source + ?Sized)) -> Result<Cow<'_, [u8]>, TreeError> {
        self.held().load(space)
    }

    /// How its bytes order against `key`, as [`Held::cmp`].
    pub(crate) fn cmp(
        &self,
        space: &(impl Source + ?Sized),
        key: &[u8],
    ) -> Result<Ordering, TreeError> {
        self.held().cmp(space, key)
    }

    /// Its bytes, to read as far as they are asked for.
    pub(crate) fn open(&self) -> Chain {
        self.held().open()
    }

    /// It as a node holds it, borrowed.
    fn held(&self) -> Held<'_> {
        Held {
            len: self.len,
            inline: &self.inline,
            overflow: self.overflow,
        }
    }

    /// Gives its overflow pages back.
    pub(crate) fn release(self, space: &mut Space) -> Result<(), TreeError> {
        let mut next = self.overflow;
        let mut left = self.byte_len().saturating_sub(self.inline.len());
        while let Some(id) = next {
            let after = {
                let page = space.read(id)?;
                let (chunk, after) = overflow(&page[..]).map_err(TreeError::damaged(id))?;
                left = left
                    .checked_sub(chunk.len())
                    .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
                after
            };
            space.release(id)?;
            next = after;
        }
        Ok(())
    }

    /// Writes it as a node holds it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.len.to_le_bytes());
        out.extend_from_slice(&self.inline);
        if let Some(first) = self.overflow {
            out.extend_from_slice(&first.get().to_le_bytes());
        }
    }

    /// How many bytes [`Payload::encode`] writes.
    pub(crate) const fn encoded_len(&self) -> usize {
        let link = match self.overflow {
            Some(_) => size_of::<u64>(),
            None => 0,
        };
        size_of::<u32>()
            .saturating_add(self.inline.len())
            .saturating_add(link)
    }

    /// Reads one back, cut as `cut` cuts.
    pub(crate) fn decode(reader: &mut Reader<'_>, cut: Cut) -> Result<Self, DecodeError> {
        let held = Held::decode(reader, cut)?;
        Ok(Self {
            len: held.len,
            inline: held.inline.to_vec(),
            overflow: held.overflow,
        })
    }

    fn byte_len(&self) -> usize {
        usize::try_from(self.len).unwrap_or(usize::MAX)
    }
}

/// A key or value as a node holds it, read in place: what reading the
/// tree goes through without copying a node.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Held<'a> {
    len: u32,
    inline: &'a [u8],
    overflow: Option<PageId>,
}

impl<'a> Held<'a> {
    /// Reads one, cut as `cut` cuts.
    pub(crate) fn decode(reader: &mut Reader<'a>, cut: Cut) -> Result<Self, DecodeError> {
        let len: u32 = reader.read()?;
        let whole = usize::try_from(len).map_err(|_| DecodeError::Invalid)?;
        let inline = reader.take(cut.inline(whole))?;
        let overflow = if whole > inline.len() {
            let first: u64 = reader.read()?;
            if first == 0 {
                return Err(DecodeError::Invalid);
            }
            Some(PageId::new(first))
        } else {
            None
        };
        Ok(Self {
            len,
            inline,
            overflow,
        })
    }

    /// All of its length.
    pub(crate) fn len(self) -> u64 {
        u64::from(self.len)
    }

    /// Whether it has overflow pages.
    pub(crate) const fn spills(self) -> bool {
        self.overflow.is_some()
    }

    /// All of its bytes.
    pub(crate) fn load(self, space: &(impl Source + ?Sized)) -> Result<Cow<'a, [u8]>, TreeError> {
        if self.overflow.is_none() {
            return Ok(Cow::Borrowed(self.inline));
        }
        Ok(Cow::Owned(self.open().into_bytes(space)?))
    }

    /// Its bytes, to read as far as they are asked for.
    pub(crate) fn open(self) -> Chain {
        Chain {
            len: usize::try_from(self.len).unwrap_or(usize::MAX),
            bytes: self.inline.to_vec(),
            pages: Vec::new(),
            next: self.overflow,
            foretold: Foretold::Next(0),
        }
    }

    /// The overflow pages its bytes likely lie in, those read first first, no
    /// more than are read ahead at a time.
    pub(crate) fn likely(self) -> impl Iterator<Item = PageId> {
        let whole = usize::try_from(self.len).unwrap_or(usize::MAX);
        let left = whole.saturating_sub(self.inline.len());
        self.overflow
            .into_iter()
            .flat_map(move |first| likely(first, left))
    }

    /// How its bytes order against `key`: from the bytes in the node
    /// alone, unless they are all of `key`'s start.
    pub(crate) fn cmp(
        self,
        space: &(impl Source + ?Sized),
        key: &[u8],
    ) -> Result<Ordering, TreeError> {
        if self.overflow.is_none() {
            return Ok(self.inline.cmp(key));
        }
        let start = key.get(..self.inline.len()).unwrap_or(key);
        match self.inline.cmp(start) {
            Ordering::Equal => Ok((*self.load(space)?).cmp(key)),
            other @ (Ordering::Less | Ordering::Greater) => Ok(other),
        }
    }
}

/// How many overflow pages are read ahead at a time.
const AHEAD: usize = 32;

/// The overflow pages, from `first` on, that the `left` bytes of a payload
/// likely lie in: pages that were given out together follow one another down,
/// as [`Payload::store`] writes the last of them first.
fn likely(first: PageId, left: usize) -> impl Iterator<Item = PageId> {
    let count = left.div_ceil(OVERFLOW).min(AHEAD);
    let down = (1..=first.get()).rev().map(PageId::new);
    down.take(count)
}

/// How far ahead the pages of a [`Chain`] were foretold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Foretold {
    /// So many of the pages to come.
    Next(usize),
    /// None are any more: they do not lie where pages likely do.
    Astray,
}

/// The bytes of a key or value, read as far as they were asked for.
#[derive(Debug, Clone)]
pub(crate) struct Chain {
    /// How many there are.
    len: usize,
    /// The first of them, which were read.
    bytes: Vec<u8>,
    /// The overflow pages those lay in.
    pages: Vec<PageId>,
    /// The page the next of them lie in, if any are left.
    next: Option<PageId>,
    foretold: Foretold,
}

impl Chain {
    /// How many bytes there are.
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    /// The first `count` of them, or all if there are fewer, reading the
    /// pages they lie in that were not read yet.
    pub(crate) fn read(
        &mut self,
        space: &(impl Source + ?Sized),
        count: usize,
    ) -> Result<&[u8], TreeError> {
        self.reach(space, count)?;
        Ok(self.bytes.get(..count).unwrap_or(&self.bytes))
    }

    /// Reads pages until it has the first `count` bytes, or all.
    fn reach(&mut self, space: &(impl Source + ?Sized), count: usize) -> Result<(), TreeError> {
        let count = count.min(self.len);
        while self.bytes.len() < count {
            self.foretell(space, count.saturating_sub(self.bytes.len()));
            self.step(space)?;
        }
        Ok(())
    }

    /// Has the pages that the next `left` bytes lie in read ahead, if they are
    /// more than one and were not yet.
    fn foretell(&mut self, space: &(impl Source + ?Sized), left: usize) {
        let (Foretold::Next(0), Some(next)) = (self.foretold, self.next) else {
            return;
        };
        let pages: Vec<PageId> = likely(next, left).collect();
        if pages.len() > 1 {
            space.foretell(&pages);
        }
        self.foretold = Foretold::Next(pages.len());
    }

    /// Reads one more page.
    fn step(&mut self, space: &(impl Source + ?Sized)) -> Result<(), TreeError> {
        let Some(id) = self.next else {
            // No page is left, though there is more to come.
            let last = self.pages.last().copied().unwrap_or_else(|| space.top());
            return Err(TreeError::damaged(last)(DecodeError::Truncated));
        };
        let page = space.page(id)?;
        let (chunk, after) = overflow(&page[..]).map_err(TreeError::damaged(id))?;
        self.bytes.extend_from_slice(chunk);
        self.pages.push(id);
        self.foretold = match self.foretold {
            Foretold::Next(more) if follows(id, after) => Foretold::Next(more.saturating_sub(1)),
            Foretold::Next(_) | Foretold::Astray => Foretold::Astray,
        };
        self.next = after;
        // They end where the pages do: a longer chain may be a loop.
        if self.bytes.len() > self.len || (self.bytes.len() == self.len && after.is_some()) {
            return Err(TreeError::damaged(id)(DecodeError::Invalid));
        }
        Ok(())
    }

    /// All of them.
    pub(crate) fn into_bytes(
        mut self,
        space: &(impl Source + ?Sized),
    ) -> Result<Vec<u8>, TreeError> {
        self.reach(space, self.len)?;
        Ok(self.bytes)
    }
}

/// Whether `after`, the overflow page after page `id`, is where it likely is, or
/// there is none.
fn follows(id: PageId, after: Option<PageId>) -> bool {
    after.is_none_or(|after| after.get().checked_add(1) == Some(id.get()))
}

/// The overflow page after the one whose bytes `page` are, if any.
pub(crate) fn next_overflow(page: &[u8]) -> Result<Option<PageId>, DecodeError> {
    overflow(page).map(|(_, next)| next)
}

/// An overflow page's bytes, of which there are some, and the page after it.
fn overflow(page: &[u8]) -> Result<(&[u8], Option<PageId>), DecodeError> {
    let mut reader = Reader::new(page);
    if Kind::read(&mut reader)? != Kind::Overflow {
        return Err(DecodeError::Invalid);
    }
    let next: u64 = reader.read()?;
    let len: u16 = reader.read()?;
    let chunk = reader
        .rest()
        .get(..usize::from(len))
        .ok_or(DecodeError::Truncated)?;
    if chunk.is_empty() {
        return Err(DecodeError::Invalid);
    }
    Ok((chunk, (next != 0).then_some(PageId::new(next))))
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::{Cut, Payload};

    /// Decoding a key or value never panics, whatever the bytes. A node is
    /// a few fixed fields and a loop of these, which proptest covers on
    /// whole pages; a proof over a whole node outlasts the CI job.
    #[kani::proof]
    #[kani::unwind(14)]
    fn decode_is_total() {
        let bytes: [u8; 12] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        let cut = if kani::any() { Cut::Key } else { Cut::Value };
        if let Some(input) = bytes.get(..len) {
            let _decoded = Payload::decode(&mut Reader::new(input), cut);
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_pages::{PageId, Pages};

    use super::{Cut, KEY_INLINE, MOST_ENTRY, OVERFLOW, Payload, VALUE_INLINE};
    use crate::TreeError;
    use crate::space::Space;

    /// The longest key and value a leaf holds take [`MOST_ENTRY`] bytes:
    /// both cut short, with links to their overflow pages.
    #[test]
    fn the_largest_entry_takes_most_entry_bytes() {
        let first = PageId::new(9);
        let key = Payload::spilled(&[1; KEY_INLINE + 1], Cut::Key, first);
        let value = Payload::spilled(&[2; VALUE_INLINE + OVERFLOW], Cut::Value, first);
        assert_eq!(key.encoded_len() + value.encoded_len(), MOST_ENTRY);
    }

    /// A chain with more in it than the value has may never end.
    #[test]
    fn a_chain_past_the_end_of_its_value_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let pages = Pages::open(dir.path()).unwrap();
        let mut space = Space::open(pages, &[], |_| Ok(Vec::new())).unwrap();
        let bytes = vec![7; VALUE_INLINE + 2 * OVERFLOW];
        let stored = Payload::store_over(&mut space, &bytes, (0, None), Cut::Value).unwrap();
        assert_eq!(*stored.load(&space).unwrap(), *bytes, "as it was stored");
        let page = u32::try_from(OVERFLOW).unwrap();
        for (less, what) in [(1, "within a page"), (page, "with a page left")] {
            let len = stored.len - less;
            let short = Payload {
                len,
                ..stored.clone()
            };
            assert!(
                matches!(short.load(&space), Err(TreeError::Damaged { .. })),
                "it ends {what}"
            );
        }
    }
}
