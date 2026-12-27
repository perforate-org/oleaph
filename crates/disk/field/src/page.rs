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

use std::cmp::{Ordering, Reverse};
use std::io;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Leaves, Stand, parting};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::len::{put_len, read_len, width};
use crate::naming::Naming;
use crate::over::over;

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
/// a page, and gives the subtree, with the contents as `naming` names them.
/// Those longer than [`SHORT`] are
/// for the caller to put after it.
pub(crate) fn encode<'l>(
    plot: &[Leaf<'l>],
    naming: Naming,
) -> Result<(Vec<u8>, Stand<'l>), FieldError> {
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
    /// The page less its checksum.
    body: &'b [u8],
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
        let end = bytes.len().checked_sub(4).ok_or(DecodeError::Truncated)?;
        let (body, crc) = bytes.split_at_checked(end).ok_or(DecodeError::Truncated)?;
        if crc32c::crc32c(body).to_le_bytes() != crc {
            return Err(DecodeError::Checksum);
        }
        let mut reader = Reader::new(body);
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
            body,
            reader,
            left,
            long,
        };
        Ok((cells, groups))
    }

    /// How many bytes of the page are read.
    const fn at(&self) -> usize {
        self.body.len().saturating_sub(self.reader.remaining())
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
            let digest = Digest::new(self.reader.read()?);
            let at = self.long;
            let size = u64::try_from(len).map_err(|_| DecodeError::Invalid)?;
            self.long = at.checked_add(size).ok_or(DecodeError::Invalid)?;
            Held::Long(Long { at, len, digest })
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

    /// Its leaves with `changes`: some keys, in order, each with the digest
    /// of what it holds instead, or none for one that holds nothing.
    #[must_use]
    pub fn digests(&self, changes: &[(&[u8], Option<Digest>)]) -> Leaves {
        let changes = changes.iter().map(|(key, digest)| (*key, *digest));
        let leaves = self.merged(0..self.spots.len(), changes);
        leaves
            .map(|(key, named)| (key.to_vec(), named.digest()))
            .collect()
    }

    /// The subtree of its leaves with `changes`, as [`Page::digests`] takes
    /// them: `None` when no leaf is left. It makes the hashes of the leaves
    /// close to a change alone.
    #[must_use]
    pub fn becomes<'p>(&'p self, changes: &[(&'p [u8], Option<Digest>)]) -> Option<Stand<'p>> {
        let changes = changes
            .iter()
            .map(|(key, digest)| (*key, (*digest, When::Now)));
        let (stand, _) = self.goes_on(&changes.collect::<Vec<_>>(), &[])?;
        Some(stand)
    }

    /// The same, when `known` says what groups with a change became before.
    ///
    /// It gives what to know the next time, too.
    pub(crate) fn goes_on<'p>(
        &'p self,
        changes: &[Change<'p>],
        known: &[Known],
    ) -> Option<(Stand<'p>, Vec<Known>)> {
        let mut parts = Vec::with_capacity(self.groups.len().saturating_add(changes.len()));
        let mut became = Vec::with_capacity(self.groups.len());
        let mut left = changes;
        let mut start = 0;
        for (at, group) in self.groups.iter().enumerate() {
            let leaves = start..group.end;
            start = group.end;
            let last = leaves.end.checked_sub(1)?;
            let ends = (self.leaf(leaves.start)?.0, self.leaf(last)?.0);
            let stand = Stand::known(ends, leaves.len(), group.hash);
            let reach = stand.reach();
            // Changes before the group, those to it, and the rest. They are
            // few, and most groups have none.
            let comes = |key: &[u8]| key.cmp(ends.0).is_lt() && !reach.takes(key);
            let before = left.iter().take_while(|(key, _)| comes(key)).count();
            let (before, from) = left.split_at_checked(before)?;
            let within = from.iter().take_while(|(key, _)| reach.takes(key));
            let (within, after) = from.split_at_checked(within.count())?;
            left = after;
            parts.extend(self.merged(0..0, held(before)).map(leaf));
            if within.is_empty() {
                parts.push(stand);
                continue;
            }
            let is_as_known = within.iter().all(|(_, (_, when))| *when == When::Before);
            let was = known.iter().find(|was| is_as_known && was.group == at);
            let becomes = match was {
                Some(was) => {
                    let since = self.outermost(leaves, within)?;
                    Some(Stand::known(since, was.leaves, was.hash))
                }
                None => Stand::over(self.merged(leaves, held(within)).map(leaf)),
            };
            became.extend(becomes.as_ref().map(|of| Known {
                group: at,
                leaves: of.leaves(),
                hash: of.hash(),
            }));
            parts.extend(becomes);
        }
        parts.extend(self.merged(0..0, held(left)).map(leaf));
        Some((Stand::over(parts)?, became))
    }

    /// The leaves at `within`, with `changes` over them.
    fn merged<'p>(
        &'p self,
        within: Range<usize>,
        changes: impl Iterator<Item = (&'p [u8], Option<Digest>)>,
    ) -> impl Iterator<Item = (&'p [u8], Named<'p>)> {
        let held = within
            .filter_map(|at| self.leaf(at))
            .map(|(key, held)| (key, Some(Named::Held(held, self.naming))));
        let changes = changes.map(|(key, digest)| (key, digest.map(Named::Digest)));
        over(held, changes).filter_map(|(key, named)| Some((key, named?)))
    }

    /// The first and the last of the keys at `within` with `changes`: it
    /// goes over none between them.
    fn outermost<'p>(
        &'p self,
        within: Range<usize>,
        changes: &[Change<'p>],
    ) -> Option<(&'p [u8], &'p [u8])> {
        let keys = within.filter_map(|at| Some((self.leaf(at)?.0, true)));
        let changes = changes.iter();
        let changes = changes.map(|(key, (digest, _))| (*key, digest.is_some()));
        let first = over(keys.clone(), changes.clone()).find(|(_, is_held)| *is_held);
        let back = |(key, is_held)| (Reverse(key), is_held);
        let last = over(keys.rev().map(back), changes.rev().map(back));
        let last = { last }.find(|(_, is_held)| *is_held);
        Some((first?.0, last?.0.0))
    }
}

/// When a key of a plot changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    /// By the time the plot noted what its groups became.
    Before,
    /// After that.
    Now,
}

/// A key that changed, with the digest of what it holds now, and when.
pub(crate) type Change<'k> = (&'k [u8], (Option<Digest>, When));

/// What `changes` say each of their keys holds.
fn held<'k>(changes: &[Change<'k>]) -> impl Iterator<Item = (&'k [u8], Option<Digest>)> {
    changes.iter().map(|(key, (digest, _))| (*key, *digest))
}

/// What a group of a page with a change became.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Known {
    /// Its place among them.
    group: usize,
    /// How many leaves it has since, one at least.
    leaves: usize,
    /// The hash of those.
    hash: Digest,
}

impl Known {
    /// Reads what [`Known::put`] wrote.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            group: read_len(reader)?,
            leaves: read_len(reader)?,
            hash: Digest::new(reader.read()?),
        })
    }

    /// Writes its place, how many leaves it has, and their hash, for a plot
    /// to note.
    pub(crate) fn put(&self, note: &mut Vec<u8>) -> io::Result<()> {
        put_len(note, self.group)?;
        put_len(note, self.leaves)?;
        note.extend_from_slice(self.hash.as_bytes());
        Ok(())
    }
}

/// What names a leaf in the hashes over it.
#[derive(Clone, Copy)]
enum Named<'p> {
    /// The digest of this, not made yet.
    Held(Held<'p>, Naming),
    Digest(Digest),
}

impl Named<'_> {
    fn digest(self) -> Digest {
        match self {
            Self::Held(held, naming) => held.digest(naming),
            Self::Digest(digest) => digest,
        }
    }
}

/// The subtree of one leaf.
fn leaf<'p>((key, named): (&'p [u8], Named<'p>)) -> Stand<'p> {
    Stand::leaf(key, named.digest())
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_crypto::merkle::{Digest, Stand};

    use super::{DIGEST, GROUP, Held, Known, Leaf, Naming, Page, SHORT, When, find, size};

    /// The page of `leaves`, whose contents are bytes, and its subtree.
    fn encode<'l>(leaves: &[Leaf<'l>]) -> Result<(Vec<u8>, Stand<'l>), crate::FieldError> {
        super::encode(leaves, Naming::WHOLE)
    }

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

    /// What a group became before is not hashed again: it is taken as known,
    /// whatever it is.
    #[test]
    fn a_group_whose_changes_are_known_is_not_hashed_again() {
        let (page, _) = encode(&[(b"a", b"1"), (b"b", b"2")]).unwrap();
        let page = Page::decode(page, 0, Naming::WHOLE).unwrap();
        let change = (&b"a"[..], Some(Digest::of(b"3")));
        let known = Known {
            group: 0,
            leaves: 2,
            hash: Digest::of(b"known"),
        };
        let becomes = |when| {
            let changes = [(change.0, (change.1, when))];
            let (stand, _) = page.goes_on(&changes, &[known]).unwrap();
            stand
        };
        let as_known = Stand::known((b"a", b"b"), 2, known.hash);
        assert_eq!(becomes(When::Before), as_known);
        assert_eq!(becomes(When::Now), page.becomes(&[change]).unwrap());
        assert_ne!(becomes(When::Now), as_known);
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
