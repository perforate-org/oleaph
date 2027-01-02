//! One plot as it lies in a field.
//!
//! ```text
//! page:  groups u16, then for each: leaves u8, hash [32];
//!        then for each leaf, in the order of their keys:
//!          shared len | rest len | rest of the key
//!          content len | the content, or when it is long:
//!                        packed len u32 | its digest [32]
//! in the file: the page, packed | crc32c u32 of that
//! ```
//!
//! A key is written less the bytes it shares with the one before it, and a
//! length as [`put_len`] writes it. The long contents lie after the page, one
//! after another, each packed as [`oleaph_packed`] says. A group is a subtree
//! of a few leaves: its hash saves making those of its leaves again when none
//! of them changed.

use std::cmp::Ordering;
use std::io;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::len::{put_len, read_len, width};
use oleaph_crypto::merkle::{Digest, Known, Leaves, Stand, cut};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::naming::Naming;

/// About how many bytes a page takes at most, unless it is of one leaf.
pub(crate) const PAGE: usize = 4096;

/// How many leaves a group has at most. More of them make the plot's hash
/// slower to follow a change, fewer take more room for hashes.
const GROUP: usize = 8;

/// How long a content is at most to lie within the page.
const SHORT: usize = 512;

/// How many bytes the packed length of a long content takes.
const LENGTH: usize = 4;

/// How many bytes a digest takes.
const DIGEST: usize = 32;

/// About how many bytes a leaf's share of its group takes: groups are a
/// little over half full.
const SHARE: usize = 6;

/// A leaf to write: its key and its content.
pub(crate) type Leaf<'a> = (&'a [u8], &'a [u8]);

/// Whether a content of `len` bytes lies after the page.
pub(crate) const fn is_long(len: usize) -> bool {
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
        LENGTH.saturating_add(DIGEST)
    } else {
        content.len()
    };
    [width(shared), width(rest), rest, width(content.len()), held]
        .into_iter()
        .sum()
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

/// A plot as it is written: its page, for [`seal`], its contents longer than
/// [`SHORT`], each packed, to go after the page, and the subtree it is.
type Written<'l> = (Vec<u8>, Vec<Vec<u8>>, Stand<'l>);

/// `page` as the file has it.
pub(crate) fn seal(page: &[u8]) -> Vec<u8> {
    let mut sealed = oleaph_packed::pack_close(page);
    sealed.extend_from_slice(&crc32c::crc32c(&sealed).to_le_bytes());
    sealed
}

/// The page that `sealed` is, as [`seal`] made it.
pub(crate) fn unseal(sealed: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let (held, crc) = sealed.split_last_chunk().ok_or(DecodeError::Truncated)?;
    if crc32c::crc32c(held) != u32::from_le_bytes(*crc) {
        return Err(DecodeError::Checksum);
    }
    oleaph_packed::unpack(held, usize::MAX)
}

/// Writes `plot`, the leaves of one subtree in the order of their keys, with
/// the contents as `naming` names them.
pub(crate) fn encode<'l>(plot: &[Leaf<'l>], naming: Naming) -> Result<Written<'l>, FieldError> {
    let named = plot
        .iter()
        .map(|&(key, content)| Some(((key, content), naming.digest(content)?)))
        .collect::<Option<Vec<(Leaf<'l>, Digest)>>>()
        .ok_or(FieldError::Unnamed)?;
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
    let mut long = Vec::new();
    for ((key, content), digest) in named {
        let alike = shared(before, key);
        let rest = key.get(alike..).unwrap_or_default();
        put_len(&mut page, alike)?;
        put_len(&mut page, rest.len())?;
        page.extend_from_slice(rest);
        put_len(&mut page, content.len())?;
        if is_long(content.len()) {
            let packed = oleaph_packed::pack_close(content);
            let len = u32::try_from(packed.len()).map_err(io::Error::other)?;
            page.extend_from_slice(&len.to_le_bytes());
            page.extend_from_slice(digest.as_bytes());
            long.push(packed);
        } else {
            page.extend_from_slice(content);
        }
        before = key;
    }
    let stand = Stand::over(stands).ok_or(FieldError::Order)?;
    Ok((page, long, stand))
}

/// A content that lies after its page: [`Field::content`] reads it.
///
/// [`Field::content`]: crate::Field::content
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Long {
    /// Where it starts in the file.
    at: u64,
    /// How many bytes it takes there, packed.
    packed: usize,
    len: usize,
    digest: Digest,
}

impl Long {
    /// Where it starts in the file.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }

    /// How many bytes it takes there.
    pub(crate) const fn size(&self) -> usize {
        self.packed
    }

    /// The content, which the file has as `packed`, or none if it is not the
    /// one that `naming` names so.
    pub(crate) fn open(&self, packed: &[u8], naming: Naming) -> Option<Vec<u8>> {
        let content = oleaph_packed::unpack(packed, self.len).ok()?;
        (naming.digest(&content) == Some(self.digest)).then_some(content)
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
    /// The content, if it lies after its page.
    pub(crate) const fn long(&self) -> Option<Long> {
        match self {
            Self::Short(_) => None,
            Self::Long(long) => Some(*long),
        }
    }

    /// The digest of the content, as `naming` makes it.
    #[must_use]
    pub fn digest(&self, naming: Naming) -> Digest {
        match self {
            Self::Short(content) => naming.of_held(content),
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

/// A leaf as a page has it.
struct Cell<'b> {
    /// How many bytes its key shares with the one before it.
    alike: usize,
    rest: &'b [u8],
    held: Held<'b>,
}

/// The leaves of a page, read one after another.
struct Cells<'b> {
    page: &'b [u8],
    reader: Reader<'b>,
    /// How many leaves are still to read.
    left: usize,
    /// Where the next long content starts in the file.
    long: u64,
}

impl<'b> Cells<'b> {
    /// Those of the page `bytes`, whose long contents start at `long` in
    /// their file, and the groups they are in.
    fn of(bytes: &'b [u8], long: u64) -> Result<(Self, Vec<Group>), DecodeError> {
        let mut reader = Reader::new(bytes);
        let mut left = 0_usize;
        let mut groups = Vec::new();
        for _ in 0..reader.read::<u16>()? {
            let leaves = reader.read::<u8>()?;
            if leaves == 0 {
                return Err(DecodeError::Invalid);
            }
            left = left.saturating_add(usize::from(leaves));
            let hash = Digest::new(reader.read()?);
            groups.push(Group { end: left, hash });
        }
        let cells = Self {
            page: bytes,
            reader,
            left,
            long,
        };
        Ok((cells, groups))
    }

    /// How many bytes of the page are read.
    const fn at(&self) -> usize {
        self.page.len().saturating_sub(self.reader.remaining())
    }

    /// The next leaf, or none at the end of the page.
    fn next(&mut self) -> Result<Option<Cell<'b>>, DecodeError> {
        let Some(left) = self.left.checked_sub(1) else {
            return match self.reader.remaining() {
                0 => Ok(None),
                _ => Err(DecodeError::Trailing),
            };
        };
        self.left = left;
        let alike = read_len(&mut self.reader)?;
        let rest = read_len(&mut self.reader)?;
        let rest = self.reader.take(rest)?;
        let len = read_len(&mut self.reader)?;
        let held = if is_long(len) {
            let size: u32 = self.reader.read()?;
            let digest = Digest::new(self.reader.read()?);
            let at = self.long;
            self.long = at
                .checked_add(u64::from(size))
                .ok_or(DecodeError::Invalid)?;
            Held::Long(Long {
                at,
                packed: usize::try_from(size).map_err(|_| DecodeError::Invalid)?,
                len,
                digest,
            })
        } else {
            Held::Short(self.reader.take(len)?)
        };
        Ok(Some(Cell { alike, rest, held }))
    }
}

/// What the page `bytes`, whose long contents start at `after` in their
/// file, holds under `key`. It puts no other key together, so it is much
/// less work than a [`Page`].
pub(crate) fn find<'b>(
    bytes: &'b [u8],
    after: u64,
    key: &[u8],
) -> Result<Option<Held<'b>>, DecodeError> {
    let (mut cells, _) = Cells::of(bytes, after)?;
    // How many bytes `key` starts alike with the leaf before, which is less.
    let mut same = 0_usize;
    while let Some(Cell { alike, rest, held }) = cells.next()? {
        match alike.cmp(&same) {
            // It differs from `key` where the one before does.
            Ordering::Greater => {}
            Ordering::Less => return Ok(None),
            Ordering::Equal => {
                let wanted = key.get(same..).unwrap_or_default();
                let more = shared(rest, wanted);
                match rest.get(more).cmp(&wanted.get(more)) {
                    Ordering::Less => same = same.saturating_add(more),
                    Ordering::Equal => return Ok(Some(held)),
                    Ordering::Greater => return Ok(None),
                }
            }
        }
    }
    Ok(None)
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
    naming: Naming,
}

impl Page {
    /// Reads the page `bytes`, whose long contents start at `after` in
    /// their file, and whose contents `naming` names.
    pub(crate) fn decode(bytes: Vec<u8>, after: u64, naming: Naming) -> Result<Self, DecodeError> {
        let (mut cells, groups) = Cells::of(&bytes, after)?;
        // Most keys share some bytes, and take more here than there.
        let mut keys = Vec::with_capacity(bytes.len());
        let mut spots = Vec::with_capacity(cells.left);
        let mut before = 0_usize;
        while let Some(Cell { alike, rest, held }) = cells.next()? {
            let start = keys.len();
            let alike = before.checked_add(alike).filter(|alike| *alike <= start);
            keys.extend_from_within(before..alike.ok_or(DecodeError::Invalid)?);
            keys.extend_from_slice(rest);
            if start > 0 && keys.get(before..start) >= keys.get(start..) {
                return Err(DecodeError::Invalid);
            }
            before = start;
            let content = match held {
                Held::Short(content) => {
                    let end = cells.at();
                    Content::Short(end.saturating_sub(content.len())..end)
                }
                Held::Long(long) => Content::Long(long),
            };
            let key = keys.len();
            spots.push(Spot { key, content });
        }
        Ok(Self {
            bytes,
            keys,
            spots,
            groups,
            naming,
        })
    }

    /// The leaf at `at`.
    pub(crate) fn leaf(&self, at: usize) -> Option<(&[u8], Held<'_>)> {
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
        self.places().filter_map(|at| self.leaf(at))
    }

    /// The places of its leaves.
    pub(crate) const fn places(&self) -> Range<usize> {
        0..self.spots.len()
    }

    /// How its contents are named.
    pub(crate) const fn naming(&self) -> Naming {
        self.naming
    }

    /// The place of the leaf of `key`.
    pub(crate) fn place(&self, key: &[u8]) -> Option<usize> {
        let mut among = self.places();
        while !among.is_empty() {
            let at = among.start.midpoint(among.end);
            match self.leaf(at)?.0.cmp(key) {
                Ordering::Less => among.start = at.saturating_add(1),
                Ordering::Equal => return Some(at),
                Ordering::Greater => among.end = at,
            }
        }
        None
    }

    /// The digest of the content of the leaf at `at`.
    pub(crate) fn digest(&self, at: usize) -> Option<Digest> {
        Some(self.leaf(at)?.1.digest(self.naming))
    }

    /// Its groups that have leaves at `places`, by the places of all of
    /// theirs, and their hashes.
    pub(crate) fn groups(&self, places: Range<usize>) -> impl Iterator<Item = Known> {
        let first = self
            .groups
            .partition_point(|group| group.end <= places.start);
        let groups = self.groups.get(first..).unwrap_or_default();
        let before = first.checked_sub(1).and_then(|at| self.groups.get(at));
        let start = before.map_or(0, |group| group.end);
        let starts = std::iter::once(start).chain(groups.iter().map(|group| group.end));
        let groups = starts.zip(groups);
        let groups = groups.map(|(from, group)| (from..group.end, group.hash));
        groups.take_while(move |(run, _)| run.start < places.end)
    }

    /// Its leaves, each with the digest of its content.
    #[must_use]
    pub fn digests(&self) -> Leaves {
        let leaves = self.leaves();
        let named = leaves.map(|(key, held)| (key.to_vec(), held.digest(self.naming)));
        named.collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_crypto::merkle::Stand;

    use super::{DIGEST, GROUP, Held, LENGTH, Leaf, Naming, Page, SHORT, find, seal, size, unseal};

    /// The page of `leaves`, whose contents are bytes, and its subtree.
    fn encode<'l>(leaves: &[Leaf<'l>]) -> Result<(Vec<u8>, Stand<'l>), crate::FieldError> {
        super::encode(leaves, Naming::WHOLE).map(|(page, _, stand)| (page, stand))
    }

    /// What `damage` makes of the page of `leaves`.
    fn altered(leaves: &[Leaf<'_>], damage: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let (mut page, _) = encode(leaves).unwrap();
        damage(&mut page);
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
        assert_eq!(page.len(), 2 + groups * (1 + DIGEST) + counted);
        let within = 1 + 5 + SHORT;
        assert_eq!(size(b"aab", leaves[1]), 1 + 1 + within, "in the page");
        assert_eq!(
            size(b"aac", leaves[2]),
            1 + 1 + 1 + 5 + LENGTH + DIGEST,
            "after it"
        );
    }

    #[test]
    fn a_sealed_page_opens_to_what_it_was_and_shows_damage() {
        let keys: Vec<[u8; 2]> = (0..=99).map(|at| [1, at]).collect();
        let leaves: Vec<Leaf<'_>> = keys.iter().map(|key| (&key[..], &[7; 30][..])).collect();
        let (page, _) = encode(&leaves).unwrap();
        let mut sealed = seal(&page);
        assert!(sealed.len() < page.len() >> 1, "{} bytes", sealed.len());
        assert_eq!(unseal(&sealed), Ok(page));
        assert_eq!(unseal(&sealed[..3]), Err(DecodeError::Truncated));
        sealed[9] ^= 1;
        assert_eq!(unseal(&sealed), Err(DecodeError::Checksum));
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

    /// Every key of up to four letters, each an `a` or a `b`: a page of some
    /// of them finds those and no other.
    #[test]
    fn a_page_finds_the_keys_it_has() {
        let mut keys = vec![Vec::new()];
        for at in 0..15 {
            let key: Vec<u8> = keys[at].clone();
            keys.extend(b"ab".map(|letter| [&key[..], &[letter]].concat()));
        }
        keys.sort();
        for (step, from) in (1..=5).flat_map(|step| (0..step).map(move |from| (step, from))) {
            let some = keys.iter().skip(from).step_by(step);
            let leaves: Vec<Leaf<'_>> = some.map(|key| (&key[..], &key[..])).collect();
            let (page, _) = encode(&leaves).unwrap();
            for key in &keys {
                let leaf: Leaf<'_> = (key, key);
                let held = leaves.contains(&leaf).then_some(Held::Short(key));
                assert_eq!(find(&page, 0, key), Ok(held), "{key:?} of {leaves:?}");
            }
        }
    }

    #[test]
    fn a_page_with_more_after_its_leaves_does_not_read() {
        let page = altered(&[(b"b", b"")], |page| page.push(0));
        assert_eq!(find(&page, 0, b"c"), Err(DecodeError::Trailing));
        assert_eq!(
            Page::decode(page, 0, Naming::WHOLE).err(),
            Some(DecodeError::Trailing)
        );
    }

    #[test]
    fn a_page_whose_keys_are_out_of_order_does_not_read() {
        let leaves: [Leaf<'_>; 2] = [(b"b", b""), (b"c", b"")];
        let whole = altered(&leaves, |_| {});
        assert!(
            Page::decode(whole, 0, Naming::WHOLE).is_ok(),
            "as it was written"
        );
        for other in *b"ab" {
            let page = altered(&leaves, |page| {
                let last = page.iter_mut().rfind(|byte| **byte == b'c').unwrap();
                *last = other;
            });
            assert_eq!(
                Page::decode(page, 0, Naming::WHOLE).err(),
                Some(DecodeError::Invalid)
            );
        }
    }
}
