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

/// The most bytes an entry takes in a leaf: its key and value, each with
/// its length and a link to its overflow pages.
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
    /// All of its length.
    /// The first of its overflow pages, if it has any.
    pub(crate) const fn first_overflow(&self) -> Option<PageId> {
        self.overflow
    }

    pub(crate) fn len(&self) -> u64 {
        u64::from(self.len)
    }

    /// Stores `bytes`, writing what does not stay in the node to overflow
    /// pages.
    pub(crate) fn store(space: &mut Space, bytes: &[u8], cut: Cut) -> Result<Self, TreeError> {
        let len = u32::try_from(bytes.len()).map_err(|_| TreeError::TooLong(bytes.len()))?;
        let (inline, rest) = bytes.split_at(cut.inline(bytes.len()));
        let mut ids = Vec::new();
        for _ in rest.chunks(OVERFLOW) {
            ids.push(space.allocate()?);
        }
        let nexts = ids.iter().skip(1).map(|id| id.get()).chain([0]);
        for ((&id, next), chunk) in ids.iter().zip(nexts).zip(rest.chunks(OVERFLOW)) {
            let chunk_len =
                u16::try_from(chunk.len()).map_err(|_| TreeError::TooLong(chunk.len()))?;
            let mut page = vec![Kind::Overflow.tag()];
            page.extend_from_slice(&next.to_le_bytes());
            page.extend_from_slice(&chunk_len.to_le_bytes());
            page.extend_from_slice(chunk);
            space.overwrite(id, &page)?;
        }
        Ok(Self {
            len,
            inline: inline.to_vec(),
            overflow: ids.first().copied(),
        })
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

    /// All of its bytes.
    pub(crate) fn load(self, space: &(impl Source + ?Sized)) -> Result<Cow<'a, [u8]>, TreeError> {
        let Some(first) = self.overflow else {
            return Ok(Cow::Borrowed(self.inline));
        };
        let whole = usize::try_from(self.len).unwrap_or(usize::MAX);
        let mut bytes = self.inline.to_vec();
        let mut next = Some(first);
        while let Some(id) = next {
            let page = space.page(id)?;
            let (chunk, after) = overflow(&page[..]).map_err(TreeError::damaged(id))?;
            bytes.extend_from_slice(chunk);
            next = after;
            // A chain longer than its length allows loops: stop it.
            if bytes.len() > whole {
                return Err(TreeError::damaged(id)(DecodeError::Invalid));
            }
        }
        if bytes.len() != whole {
            return Err(TreeError::damaged(first)(DecodeError::Truncated));
        }
        Ok(Cow::Owned(bytes))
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

/// An overflow page's bytes and the page after it.
/// The overflow page after the one whose bytes `page` are, if any.
pub(crate) fn next_overflow(page: &[u8]) -> Result<Option<PageId>, DecodeError> {
    overflow(page).map(|(_, next)| next)
}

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
    use oleaph_pages::PageId;

    use super::{Cut, KEY_INLINE, MOST_ENTRY, OVERFLOW, Payload, VALUE_INLINE};

    /// The longest key and value a leaf holds take [`MOST_ENTRY`] bytes:
    /// both cut short, with links to their overflow pages.
    #[test]
    fn the_largest_entry_takes_most_entry_bytes() {
        let first = PageId::new(9);
        let key = Payload::spilled(&[1; KEY_INLINE + 1], Cut::Key, first);
        let value = Payload::spilled(&[2; VALUE_INLINE + OVERFLOW], Cut::Value, first);
        assert_eq!(key.encoded_len() + value.encoded_len(), MOST_ENTRY);
    }
}
