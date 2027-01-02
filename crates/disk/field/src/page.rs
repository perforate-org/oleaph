//! One plot as it lies in a field.
//!
//! ```text
//! page:  groups u16, then for each: leaves u8, hash [32];
//!        then for each leaf, in the order of their keys:
//!          shared len | rest len | rest of the key
//!          content len | the content, or when it is long:
//!                        sheaf u8 | at u32 | packed len u32 | its digest [32]
//!                        | dated u8 | its date u64 if that is 1
//! in the file: the page, packed | crc32c u32 of that
//! ```
//!
//! A key is written less the bytes it shares with the one before it, and a
//! length as [`put_len`] writes it. A long content lies in one of the sheaves of
//! the field, as that counts them. A group is a subtree of a few leaves: its
//! hash saves making those of its leaves again when none of them changed.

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

/// How many bytes a page has of a long content without a date, but for its
/// length and its digest.
const PLACE: usize = 10;

/// How many bytes a digest takes.
const DIGEST: usize = 32;

/// About how many bytes a leaf's share of its group takes: groups are a
/// little over half full.
const SHARE: usize = 6;

/// A leaf to write: its key and its content.
pub(crate) type Leaf<'a> = (&'a [u8], Held<'a>);

/// Whether a content of `len` bytes lies apart from its page.
pub(crate) const fn is_long(len: usize) -> bool {
    len > SHORT
}

/// How many bytes `a` and `b` start alike.
fn shared(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// How many bytes `leaf` takes in a page after one of the key `before`.
fn size(before: &[u8], (key, held): Leaf<'_>) -> usize {
    let shared = shared(before, key);
    let rest = key.len().saturating_sub(shared);
    let (len, takes) = match held {
        Held::Short(content) => (content.len(), content.len()),
        Held::Long(long) => {
            let date = long.date.map_or(0, |date| date.to_le_bytes().len());
            let named = PLACE.saturating_add(DIGEST);
            (long.len, named.saturating_add(date))
        }
    };
    [width(shared), width(rest), rest, width(len), takes]
        .into_iter()
        .sum()
}

/// Cuts `leaves`, all those within `bounds` in the order of their keys,
/// into plots: no key outside of the bounds belongs in one.
pub(crate) fn plots<'l>(leaves: &[Leaf<'l>], bounds: &Bounds) -> Vec<Vec<Leaf<'l>>> {
    // Each leaf with how many bytes all up to it take.
    let mut before: Leaf<'_> = (&[], Held::Short(&[]));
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
/// the contents as `naming` names them, as a page for [`seal`], and gives the
/// subtree it is.
pub(crate) fn encode<'l>(
    plot: &[Leaf<'l>],
    naming: Naming,
) -> Result<(Vec<u8>, Stand<'l>), FieldError> {
    let digest = |held| match held {
        Held::Short(content) => naming.digest(content),
        Held::Long(long) => Some(long.digest),
    };
    let named = plot
        .iter()
        .map(|&(key, held)| Some(((key, held), digest(held)?)))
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
    for ((key, held), _) in named {
        let alike = shared(before, key);
        let rest = key.get(alike..).unwrap_or_default();
        put_len(&mut page, alike)?;
        put_len(&mut page, rest.len())?;
        page.extend_from_slice(rest);
        match held {
            Held::Short(content) => {
                put_len(&mut page, content.len())?;
                page.extend_from_slice(content);
            }
            Held::Long(long) => {
                put_len(&mut page, long.len)?;
                long.put(&mut page)?;
            }
        }
        before = key;
    }
    let stand = Stand::over(stands).ok_or(FieldError::Order)?;
    Ok((page, stand))
}

/// A content that lies apart from its page: [`Field::content`] reads it.
///
/// [`Field::content`]: crate::Field::content
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Long {
    /// Which of the sheaves of its field it is in.
    sheaf: u8,
    /// Where it starts there.
    at: u64,
    /// How many bytes it takes there, packed.
    packed: usize,
    len: usize,
    digest: Digest,
    date: Option<u64>,
}

impl Long {
    /// A content of `len` bytes that lies nowhere yet, with its digest and
    /// its [date](Naming::dated).
    pub(crate) const fn new(len: usize, digest: Digest, date: Option<u64>) -> Self {
        Self {
            sheaf: 0,
            at: 0,
            packed: 0,
            len,
            digest,
            date,
        }
    }

    /// The same where another field counts its sheaf as `sheaf`.
    pub(crate) const fn within(self, sheaf: u8) -> Self {
        Self { sheaf, ..self }
    }

    /// The same where it starts at `at` in its sheaf, and takes `packed` bytes
    /// there.
    pub(crate) const fn placed(self, at: u64, packed: usize) -> Self {
        Self { at, packed, ..self }
    }

    /// Which of the sheaves of its field it is in.
    pub(crate) const fn sheaf(&self) -> u8 {
        self.sheaf
    }

    /// Where it starts there.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }

    /// How many bytes it takes there, packed.
    pub(crate) const fn size(&self) -> usize {
        self.packed
    }

    /// How many bytes it is.
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    /// Whether `next` starts where it ends.
    pub(crate) fn meets(&self, next: &Self) -> bool {
        let end = u64::try_from(self.packed).ok();
        let end = end.and_then(|packed| self.at.checked_add(packed));
        self.sheaf == next.sheaf && end == Some(next.at)
    }

    /// Adds what a page has of it after its length to `page`.
    fn put(&self, page: &mut Vec<u8>) -> io::Result<()> {
        page.push(self.sheaf);
        let at = u32::try_from(self.at).map_err(io::Error::other)?;
        page.extend_from_slice(&at.to_le_bytes());
        let packed = u32::try_from(self.packed).map_err(io::Error::other)?;
        page.extend_from_slice(&packed.to_le_bytes());
        page.extend_from_slice(self.digest.as_bytes());
        page.push(u8::from(self.date.is_some()));
        page.extend(self.date.iter().flat_map(|date| date.to_le_bytes()));
        Ok(())
    }

    /// Reads what [`Long::put`] wrote of one of `len` bytes.
    fn read(reader: &mut Reader<'_>, len: usize) -> Result<Self, DecodeError> {
        let sheaf = reader.read()?;
        let at: u32 = reader.read()?;
        let packed: u32 = reader.read()?;
        let digest = Digest::new(reader.read()?);
        let date = match reader.read()? {
            0 => None,
            1 => Some(reader.read()?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let packed = usize::try_from(packed).map_err(|_| DecodeError::Invalid)?;
        let named = Self::new(len, digest, date).within(sheaf);
        Ok(named.placed(at.into(), packed))
    }

    /// The content, which its sheaf has as `packed`, or none if it is not the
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
    /// The content, if it lies apart from its page.
    pub(crate) const fn long(&self) -> Option<Long> {
        match self {
            Self::Short(_) => None,
            Self::Long(long) => Some(*long),
        }
    }

    /// The date of the content, as `naming` gives it.
    pub(crate) fn date(&self, naming: Naming) -> Option<u64> {
        match self {
            Self::Short(content) => naming.date(content),
            Self::Long(long) => long.date,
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
}

impl<'b> Cells<'b> {
    /// Those of the page `bytes`, and the groups they are in.
    fn of(bytes: &'b [u8]) -> Result<(Self, Vec<Group>), DecodeError> {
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
            Held::Long(Long::read(&mut self.reader, len)?)
        } else {
            Held::Short(self.reader.take(len)?)
        };
        Ok(Some(Cell { alike, rest, held }))
    }
}

/// What the page `bytes` holds under `key`. It puts no other key together, so
/// it is much less work than a [`Page`].
pub(crate) fn find<'b>(bytes: &'b [u8], key: &[u8]) -> Result<Option<Held<'b>>, DecodeError> {
    let (mut cells, _) = Cells::of(bytes)?;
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
    /// Reads the page `bytes`, whose contents `naming` names.
    pub(crate) fn decode(bytes: Vec<u8>, naming: Naming) -> Result<Self, DecodeError> {
        let (mut cells, groups) = Cells::of(&bytes)?;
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

    use super::{
        DIGEST, Digest, GROUP, Held, Leaf, Long, Naming, PLACE, Page, SHORT, find, seal, size,
        unseal,
    };

    /// The page of `leaves`, whose contents are bytes, and its subtree.
    fn encode<'l>(leaves: &[Leaf<'l>]) -> Result<(Vec<u8>, Stand<'l>), crate::FieldError> {
        super::encode(leaves, Naming::WHOLE)
    }

    /// What `damage` makes of the page of `leaves`.
    fn altered(leaves: &[Leaf<'_>], damage: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let (mut page, _) = encode(leaves).unwrap();
        damage(&mut page);
        page
    }

    #[test]
    fn a_leaf_takes_the_bytes_it_is_counted_for() {
        let contents = [vec![7; SHORT - 1], vec![7; SHORT]];
        let digest = Digest::of(b"long");
        let long = |date| Held::Long(Long::new(SHORT + 1, digest, date).within(3).placed(9, 5));
        let leaves: [Leaf<'_>; 4] = [
            (b"aab", Held::Short(&contents[0])),
            (b"aac", Held::Short(&contents[1])),
            (b"ab", long(None)),
            (b"ac", long(Some(8))),
        ];
        let (page, _) = encode(&leaves).unwrap();
        let before = std::iter::once(&b""[..]).chain(leaves.map(|(key, _)| key));
        let counted: usize = before
            .zip(&leaves)
            .map(|(before, leaf)| size(before, *leaf))
            .sum();
        let groups = usize::from(page[0]);
        assert_eq!(page.len(), 2 + groups * (1 + DIGEST) + counted);
        let within = 1 + 5 + SHORT;
        assert_eq!(size(b"aab", leaves[1]), 1 + 1 + within, "in the page");
        let apart = 1 + 1 + 1 + 5 + PLACE + DIGEST;
        assert_eq!(size(b"aac", leaves[2]), apart, "apart from it");
        assert_eq!(size(b"ab", leaves[3]), apart + 8, "with a date");
        for (key, held) in leaves {
            assert_eq!(find(&page, key), Ok(Some(held)));
        }
    }

    #[test]
    fn a_long_content_meets_the_one_that_starts_where_it_ends() {
        let long = |sheaf, at| {
            let long = Long::new(600, Digest::of(b""), None);
            long.within(sheaf).placed(at, 10)
        };
        assert!(long(1, 5).meets(&long(1, 15)));
        for (sheaf, at) in [(2, 15), (1, 14), (1, 16), (1, 5)] {
            assert!(!long(1, 5).meets(&long(sheaf, at)), "{sheaf} {at}");
        }
    }

    #[test]
    fn a_sealed_page_opens_to_what_it_was_and_shows_damage() {
        let keys: Vec<[u8; 2]> = (0..=99).map(|at| [1, at]).collect();
        let leaves: Vec<Leaf<'_>> = keys
            .iter()
            .map(|key| (&key[..], Held::Short(&[7; 30])))
            .collect();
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
        let leaves: Vec<Leaf<'_>> = keys
            .iter()
            .map(|key| (&key[..], Held::Short(b"")))
            .collect();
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
            let leaves: Vec<Leaf<'_>> = some.map(|key| (&key[..], Held::Short(key))).collect();
            let (page, _) = encode(&leaves).unwrap();
            for key in &keys {
                let leaf: Leaf<'_> = (key, Held::Short(key));
                let held = leaves.contains(&leaf).then_some(Held::Short(key));
                assert_eq!(find(&page, key), Ok(held), "{key:?} of {leaves:?}");
            }
        }
    }

    #[test]
    fn a_page_with_more_after_its_leaves_does_not_read() {
        let page = altered(&[(b"b", Held::Short(b""))], |page| page.push(0));
        assert_eq!(find(&page, b"c"), Err(DecodeError::Trailing));
        assert_eq!(
            Page::decode(page, Naming::WHOLE).err(),
            Some(DecodeError::Trailing)
        );
    }

    #[test]
    fn a_page_whose_keys_are_out_of_order_does_not_read() {
        let leaves: [Leaf<'_>; 2] = [(b"b", Held::Short(b"")), (b"c", Held::Short(b""))];
        let whole = altered(&leaves, |_| {});
        assert!(
            Page::decode(whole, Naming::WHOLE).is_ok(),
            "as it was written"
        );
        for other in *b"ab" {
            let page = altered(&leaves, |page| {
                let last = page.iter_mut().rfind(|byte| **byte == b'c').unwrap();
                *last = other;
            });
            assert_eq!(
                Page::decode(page, Naming::WHOLE).err(),
                Some(DecodeError::Invalid)
            );
        }
    }
}
