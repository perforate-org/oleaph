//! One plot as it lies in a field.
//!
//! ```text
//! page:  groups u16, then for each: leaves u8, hash [32];
//!        then for each leaf, in the order of their keys:
//!          shared len | rest len | rest of the key
//!          content len | the content, or its digest [32] when it is long;
//!        crc32c u32 of all that
//! ```
//!
//! A key is written less the bytes it shares with the one before it, and a
//! length as [`put_len`] writes it. The long contents lie after the page,
//! one after another. A group is a subtree of a few leaves: its hash saves
//! making those of its leaves again when none of them changed.

use std::io;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Leaves, Stand, parting};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::len::{put_len, read_len, width};

/// About how many bytes a page takes at most, unless it is of one leaf.
const PAGE: usize = 4096;

/// How many leaves a group has at most. More of them make the plot's hash
/// slower to follow a change, fewer take more room for hashes.
const GROUP: usize = 8;

/// How long a content is at most to lie within the page.
const SHORT: usize = 512;

/// How many bytes a digest takes.
const DIGEST: usize = 32;

/// About how many bytes a leaf's share of its group takes: groups are a
/// little over half full.
const SHARE: usize = 6;

/// A leaf to write: its key and its content.
pub(crate) type Leaf<'a> = (&'a [u8], &'a [u8]);

/// Whether a content of `len` bytes lies after the page.
const fn is_long(len: usize) -> bool {
    len > SHORT
}

/// How many bytes `a` and `b` start alike.
fn shared(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// How many bytes `leaf` takes in a page after one of the key `before`.
fn size(before: &[u8], (key, content): Leaf<'_>) -> usize {
    let shared = shared(before, key);
    let rest = key.len().saturating_sub(shared);
    let held = if is_long(content.len()) {
        DIGEST
    } else {
        content.len()
    };
    [width(shared), width(rest), rest, width(content.len()), held]
        .into_iter()
        .sum()
}

/// Cuts `leaves` into the fewest subtrees of the tree over it that `fits`
/// says are small enough, or are one leaf, in the order of their keys.
fn cut<T>(leaves: &[T], key: impl Fn(&T) -> &[u8], fits: impl Fn(&[T]) -> bool) -> Vec<&[T]> {
    let mut parts = Vec::new();
    let mut pending = vec![leaves];
    while let Some(run) = pending.pop() {
        let halves = parting(run, &key).filter(|_| !fits(run));
        match halves.and_then(|left| run.split_at_checked(left)) {
            Some((left, right)) => pending.extend([right, left]),
            None if run.is_empty() => {}
            None => parts.push(run),
        }
    }
    parts
}

/// Cuts `leaves`, all those within `bounds` in the order of their keys,
/// into plots: no key outside of the bounds belongs in one.
pub(crate) fn plots<'l>(leaves: &[Leaf<'l>], bounds: &Bounds) -> Vec<Vec<Leaf<'l>>> {
    // Each leaf with how many bytes all up to it take.
    let mut before: Leaf<'_> = (&[], &[]);
    let mut all = 0_usize;
    let sized: Vec<(usize, Leaf<'l>)> = leaves
        .iter()
        .map(|&leaf| {
            all = all
                .saturating_add(size(before.0, leaf))
                .saturating_add(SHARE);
            before = leaf;
            (all, leaf)
        })
        .collect();
    let fits = |run: &[(usize, Leaf<'_>)]| {
        let ends = run.first().zip(run.last());
        ends.is_none_or(|((first, (start, _)), (last, (end, _)))| {
            last.saturating_sub(*first) <= PAGE && bounds.hold(start, end)
        })
    };
    cut(&sized, |(_, (key, _))| key, fits)
        .into_iter()
        .map(|run| run.iter().map(|(_, leaf)| *leaf).collect())
        .collect()
}

/// Writes `plot`, the leaves of one subtree in the order of their keys, as
/// a page, and gives the subtree. The contents longer than [`SHORT`] are
/// for the caller to put after it.
pub(crate) fn encode<'l>(plot: &[Leaf<'l>]) -> Result<(Vec<u8>, Stand<'l>), FieldError> {
    let named: Vec<(Leaf<'l>, Digest)> = plot
        .iter()
        .map(|&(key, content)| ((key, content), Digest::of(content)))
        .collect();
    let groups = cut(&named, |((key, _), _)| key, |run| run.len() <= GROUP);
    let mut page = Vec::with_capacity(PAGE);
    let count = u16::try_from(groups.len()).map_err(io::Error::other)?;
    page.extend_from_slice(&count.to_le_bytes());
    let mut stands = Vec::with_capacity(groups.len());
    for group in groups {
        let leaves = group.iter().map(|((key, _), of)| Stand::leaf(key, *of));
        let stand = Stand::over(leaves).ok_or(FieldError::Order)?;
        page.push(u8::try_from(stand.leaves()).map_err(io::Error::other)?);
        page.extend_from_slice(stand.hash().as_bytes());
        stands.push(stand);
    }
    let mut before: &[u8] = &[];
    for ((key, content), digest) in named {
        let alike = shared(before, key);
        let rest = key.get(alike..).unwrap_or_default();
        put_len(&mut page, alike)?;
        put_len(&mut page, rest.len())?;
        page.extend_from_slice(rest);
        put_len(&mut page, content.len())?;
        page.extend_from_slice(if is_long(content.len()) {
            digest.as_bytes()
        } else {
            content
        });
        before = key;
    }
    page.extend_from_slice(&crc32c::crc32c(&page).to_le_bytes());
    let stand = Stand::over(stands).ok_or(FieldError::Order)?;
    Ok((page, stand))
}

/// The contents of `plot` to put after its page, in their order.
pub(crate) fn long<'l>(plot: &[Leaf<'l>]) -> impl Iterator<Item = &'l [u8]> {
    let contents = plot.iter().map(|(_, content)| *content);
    contents.filter(|content| is_long(content.len()))
}

/// A content that lies after its page: [`Field::content`] reads it.
///
/// [`Field::content`]: crate::Field::content
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Long {
    /// Where it starts in the file.
    at: u64,
    len: usize,
    digest: Digest,
}

impl Long {
    /// Where it starts in the file.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }

    /// How many bytes it takes.
    pub(crate) const fn size(&self) -> usize {
        self.len
    }
}

/// What a leaf of a page holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Held<'p> {
    /// This.
    Short(&'p [u8]),
    /// A content the page does not hold itself.
    Long(Long),
}

impl Held<'_> {
    /// The digest of the content.
    #[must_use]
    pub fn digest(&self) -> Digest {
        match self {
            Self::Short(content) => Digest::of(content),
            Self::Long(long) => long.digest,
        }
    }
}

/// Where a leaf of a page is.
#[derive(Debug, Clone)]
struct Spot {
    /// Where its key ends among the keys.
    key: usize,
    content: Content,
}

/// Where the content of a leaf is.
#[derive(Debug, Clone)]
enum Content {
    /// Here in the page.
    Short(Range<usize>),
    Long(Long),
}

/// A subtree of a few leaves of a page.
#[derive(Debug, Clone)]
struct Group {
    /// How many leaves of the page are before its end.
    end: usize,
    hash: Digest,
}

/// A plot read from a [`Field`](crate::Field): its leaves, in the order of
/// their keys.
#[derive(Debug, Clone)]
pub struct Page {
    bytes: Vec<u8>,
    /// The keys, each whole, one after another.
    keys: Vec<u8>,
    spots: Vec<Spot>,
    groups: Vec<Group>,
}

impl Page {
    /// Reads the page `bytes`, whose long contents start at `after` in
    /// their file.
    pub(crate) fn decode(bytes: Vec<u8>, after: u64) -> Result<Self, DecodeError> {
        let end = bytes.len().checked_sub(4).ok_or(DecodeError::Truncated)?;
        let (body, crc) = bytes.split_at_checked(end).ok_or(DecodeError::Truncated)?;
        if crc32c::crc32c(body).to_le_bytes() != crc {
            return Err(DecodeError::Checksum);
        }
        let mut reader = Reader::new(body);
        let mut count = 0_usize;
        let mut groups = Vec::new();
        for _ in 0..reader.read::<u16>()? {
            let leaves = reader.read::<u8>()?;
            if leaves == 0 {
                return Err(DecodeError::Invalid);
            }
            count = count.saturating_add(usize::from(leaves));
            let hash = Digest::new(reader.read()?);
            groups.push(Group { end: count, hash });
        }
        let mut keys = Vec::new();
        let mut spots = Vec::with_capacity(count);
        let (mut before, mut at) = (0_usize, after);
        for _ in 0..count {
            let start = keys.len();
            let alike = before.checked_add(read_len(&mut reader)?);
            let alike = alike.filter(|alike| *alike <= start);
            keys.extend_from_within(before..alike.ok_or(DecodeError::Invalid)?);
            let rest = read_len(&mut reader)?;
            keys.extend_from_slice(reader.take(rest)?);
            if start > 0 && keys.get(before..start) >= keys.get(start..) {
                return Err(DecodeError::Invalid);
            }
            before = start;
            let len = read_len(&mut reader)?;
            let content = if is_long(len) {
                let digest = Digest::new(reader.read()?);
                let long = Long { at, len, digest };
                let len = u64::try_from(len).map_err(|_| DecodeError::Invalid)?;
                at = at.checked_add(len).ok_or(DecodeError::Invalid)?;
                Content::Long(long)
            } else {
                let from = end.saturating_sub(reader.remaining());
                let _content = reader.take(len)?;
                Content::Short(from..from.saturating_add(len))
            };
            let key = keys.len();
            spots.push(Spot { key, content });
        }
        reader.finish()?;
        Ok(Self {
            bytes,
            keys,
            spots,
            groups,
        })
    }

    /// The leaf at `at`.
    fn leaf(&self, at: usize) -> Option<(&[u8], Held<'_>)> {
        let spot = self.spots.get(at)?;
        let start = match at.checked_sub(1) {
            Some(before) => self.spots.get(before)?.key,
            None => 0,
        };
        let held = match &spot.content {
            Content::Short(within) => Held::Short(self.bytes.get(within.clone())?),
            Content::Long(long) => Held::Long(*long),
        };
        Some((self.keys.get(start..spot.key)?, held))
    }

    /// Its leaves, in the order of their keys.
    #[must_use]
    pub fn leaves(&self) -> impl DoubleEndedIterator<Item = (&[u8], Held<'_>)> {
        (0..self.spots.len()).filter_map(|at| self.leaf(at))
    }

    /// What it holds under `key`.
    #[must_use]
    pub fn get(&self, key: &[u8]) -> Option<Held<'_>> {
        let (_, held) = self
            .leaves()
            .find(|(held, _)| *held >= key)
            .filter(|(held, _)| *held == key)?;
        Some(held)
    }

    /// Its leaves with `changes`: some keys, in order, each with the digest
    /// of what it holds instead, or none for one that holds nothing.
    #[must_use]
    pub fn digests(&self, changes: &[(&[u8], Option<Digest>)]) -> Leaves {
        let leaves = self.merged(0..self.spots.len(), changes);
        leaves.map(|(key, digest)| (key.to_vec(), digest)).collect()
    }

    /// The subtree of its leaves with `changes`, as [`Page::digests`] takes
    /// them: `None` when no leaf is left. It makes the hashes of the leaves
    /// close to a change alone.
    #[must_use]
    pub fn becomes<'p>(&'p self, changes: &[(&'p [u8], Option<Digest>)]) -> Option<Stand<'p>> {
        let mut parts = Vec::with_capacity(self.groups.len().saturating_add(changes.len()));
        let mut left = changes;
        let mut start = 0;
        for group in &self.groups {
            let leaves = start..group.end;
            start = group.end;
            let last = leaves.end.checked_sub(1)?;
            let ends = (self.leaf(leaves.start)?.0, self.leaf(last)?.0);
            let stand = Stand::known(ends, leaves.len(), group.hash);
            // Changes before the group, those to it, and the rest.
            let before =
                left.partition_point(|(key, _)| (*key).cmp(ends.0).is_lt() && !stand.takes(key));
            let (before, from) = left.split_at_checked(before)?;
            let within = from.partition_point(|(key, _)| stand.takes(key));
            let (within, after) = from.split_at_checked(within)?;
            left = after;
            parts.extend(self.merged(0..0, before).map(leaf));
            if within.is_empty() {
                parts.push(stand);
            } else {
                parts.extend(self.merged(leaves, within).map(leaf));
            }
        }
        parts.extend(self.merged(0..0, left).map(leaf));
        Stand::over(parts)
    }

    /// The leaves at `within`, with `changes` over them.
    fn merged<'p>(
        &'p self,
        within: Range<usize>,
        changes: &[(&'p [u8], Option<Digest>)],
    ) -> impl Iterator<Item = (&'p [u8], Digest)> {
        let place = |key: &[u8]| changes.binary_search_by(|(other, _)| (*other).cmp(key));
        let held = within
            .filter_map(|at| self.leaf(at))
            .filter(|(key, _)| place(key).is_err())
            .map(|(key, held)| (key, Some(held.digest())));
        let mut merged: Vec<_> = held.chain(changes.iter().copied()).collect();
        merged.sort_unstable_by_key(|(key, _)| *key);
        merged
            .into_iter()
            .filter_map(|(key, digest)| Some((key, digest?)))
    }
}

/// The subtree of one leaf.
fn leaf((key, digest): (&[u8], Digest)) -> Stand<'_> {
    Stand::leaf(key, digest)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;

    use super::{DIGEST, GROUP, Leaf, Page, SHORT, encode, size};

    /// The page of `leaves`, with a checksum over what `damage` made of it.
    fn altered(leaves: &[Leaf<'_>], damage: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let (mut page, _) = encode(leaves).unwrap();
        page.truncate(page.len().saturating_sub(4));
        damage(&mut page);
        let crc = crc32c::crc32c(&page);
        page.extend_from_slice(&crc.to_le_bytes());
        page
    }

    #[test]
    fn a_leaf_takes_the_bytes_it_is_counted_for() {
        let contents = [vec![7; SHORT - 1], vec![7; SHORT], vec![7; SHORT + 1]];
        let keys = [&b"aab"[..], b"aac", b"ab"];
        let leaves: Vec<Leaf<'_>> = keys
            .into_iter()
            .zip(contents.iter().map(Vec::as_slice))
            .collect();
        let (page, _) = encode(&leaves).unwrap();
        let before = std::iter::once(&b""[..]).chain(keys);
        let counted: usize = before
            .zip(&leaves)
            .map(|(before, leaf)| size(before, *leaf))
            .sum();
        let groups = usize::from(page[0]);
        assert_eq!(page.len(), 2 + groups * (1 + DIGEST) + counted + 4);
        let within = 1 + 5 + SHORT;
        assert_eq!(size(b"aab", leaves[1]), 1 + 1 + within, "in the page");
        assert_eq!(size(b"aac", leaves[2]), 1 + 1 + 1 + 5 + DIGEST, "after it");
    }

    #[test]
    fn a_group_is_of_few_leaves() {
        let keys: Vec<[u8; 1]> = (0..=99).map(|at| [at]).collect();
        let leaves: Vec<Leaf<'_>> = keys.iter().map(|key| (&key[..], &b""[..])).collect();
        let (page, stand) = encode(&leaves).unwrap();
        let groups = usize::from(page[0]);
        let sizes: Vec<usize> = (0..groups)
            .map(|group| usize::from(page[2 + group * (1 + DIGEST)]))
            .collect();
        assert!(sizes.iter().all(|few| *few <= GROUP), "{sizes:?}");
        assert!(groups <= 25, "{groups} of them");
        assert_eq!(sizes.iter().sum::<usize>(), 100);
        assert_eq!(stand.leaves(), 100);
    }

    #[test]
    fn a_page_whose_keys_are_out_of_order_does_not_read() {
        let leaves: [Leaf<'_>; 2] = [(b"b", b""), (b"c", b"")];
        let whole = altered(&leaves, |_| {});
        assert!(Page::decode(whole, 0).is_ok(), "as it was written");
        for other in *b"ab" {
            let page = altered(&leaves, |page| {
                let last = page.iter_mut().rfind(|byte| **byte == b'c').unwrap();
                *last = other;
            });
            assert_eq!(Page::decode(page, 0).err(), Some(DecodeError::Invalid));
        }
    }
}
