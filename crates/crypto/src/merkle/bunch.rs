//! A few leaves that lie side by side in a [`Tree`](super::Tree), in one
//! run of bytes.
//!
//! The branches between them are not kept: their places follow from the
//! keys, and their hashes are made again from the few leaves below when
//! one of them changed or a witness shows some of them.

use std::cmp::Ordering;

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::stand::{Stand, grow};
use crate::merkle::witness::Item;
use crate::merkle::{Digest, fork, leaf};

/// How many leaves a bunch holds at most.
const MOST: usize = 8;

/// How many bytes the keys of a bunch of several leaves take together at
/// most, so that a write into it copies few.
const KEYS: usize = 512;

/// How many leaves bunches joined hold at most: half of [`MOST`].
const FEW: usize = MOST >> 1;

/// How many bytes the keys of bunches joined take at most: half of
/// [`KEYS`].
const SHORT: usize = KEYS >> 1;

/// How many bytes a digest takes.
const DIGEST: usize = 32;

/// How many bytes the end of a key takes.
const END: usize = 2;

/// Some leaves of a tree, in the order of their keys, that are all of
/// those below one place in it. It holds at least one.
///
/// Its bytes are the count of its leaves, where each key but the last
/// ends among the keys, `u16` little-endian, the digests, and the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bunch(Box<[u8]>);

/// Leaves of a tree, in the order of their keys: any number of them,
/// with keys of any length.
struct Run<'a>(Vec<(&'a [u8], Digest)>);

/// What is cut from beside something else: where the keys of the two part,
/// and the side the other is on.
pub(super) type Cut<T> = (Position, Side, T);

impl Run<'_> {
    /// How many bytes its keys take.
    fn keys(&self) -> usize {
        self.0.iter().map(|(key, _)| key.len()).sum()
    }

    /// Whether one bunch may hold it.
    fn fits(&self) -> bool {
        self.0.len() <= 1 || (self.0.len() <= MOST && self.keys() <= KEYS)
    }

    /// It in two where its keys first part, unless one bunch may hold it.
    fn halves(&self) -> Option<(Position, Self, Self)> {
        if self.fits() { None } else { self.parted() }
    }

    /// It in two where its keys first part, unless it is one leaf.
    fn parted(&self) -> Option<(Position, Self, Self)> {
        let ((first, _), (last, _)) = (self.0.first()?, self.0.last()?);
        let at = split(first, last)?;
        let left = self
            .0
            .partition_point(|(key, _)| side(key, at) == Side::Left);
        let (left, right) = self.0.split_at_checked(left)?;
        Some((at, Self(left.to_vec()), Self(right.to_vec())))
    }

    /// It as a bunch: one that [`Run::fits`].
    fn bunch(&self) -> Bunch {
        let heads = self.0.len().saturating_mul(DIGEST.saturating_add(END));
        let room = self.keys().saturating_add(heads).saturating_add(1);
        let mut bytes = Vec::with_capacity(room);
        bytes.push(u8::try_from(self.0.len()).unwrap_or(u8::MAX));
        let mut end = 0_u16;
        if let Some((_, before)) = self.0.split_last() {
            for (key, _) in before {
                end = end.saturating_add(u16::try_from(key.len()).unwrap_or(u16::MAX));
                bytes.extend_from_slice(&end.to_le_bytes());
            }
        }
        for (_, digest) in &self.0 {
            bytes.extend_from_slice(digest.as_bytes());
        }
        for (key, _) in &self.0 {
            bytes.extend_from_slice(key);
        }
        Bunch(bytes.into_boxed_slice())
    }
}

impl Bunch {
    /// The bunch of one leaf.
    pub(super) fn one(key: &[u8], digest: Digest) -> Self {
        Run(vec![(key, digest)]).bunch()
    }

    /// How many leaves it holds.
    pub(super) fn len(&self) -> usize {
        self.0.first().map_or(0, |len| usize::from(*len))
    }

    /// Where its digests start.
    fn digests(&self) -> usize {
        self.len()
            .saturating_sub(1)
            .saturating_mul(END)
            .saturating_add(1)
    }

    /// Its keys, one after another.
    fn keys(&self) -> &[u8] {
        let heads = self
            .len()
            .saturating_mul(DIGEST)
            .saturating_add(self.digests());
        self.0.get(heads..).unwrap_or_default()
    }

    /// Where the key of the leaf at `at` ends among the keys, unless it is
    /// the last.
    fn end(&self, at: usize) -> Option<usize> {
        if at.checked_add(1)? >= self.len() {
            return None;
        }
        let from = at.checked_mul(END)?.checked_add(1)?;
        let end = self.0.get(from..)?.first_chunk()?;
        Some(usize::from(u16::from_le_bytes(*end)))
    }

    /// The key of the leaf at `at`.
    fn key(&self, at: usize) -> Option<&[u8]> {
        let start = match at.checked_sub(1) {
            Some(before) => self.end(before)?,
            None => 0,
        };
        let keys = self.keys();
        keys.get(start..self.end(at).unwrap_or(keys.len()))
    }

    /// Where the digest of the leaf at `at` is.
    fn place(&self, at: usize) -> usize {
        at.saturating_mul(DIGEST).saturating_add(self.digests())
    }

    /// The digest of the leaf at `at`.
    pub(super) fn digest(&self, at: usize) -> Option<Digest> {
        let digest = self.0.get(self.place(at)..)?.first_chunk()?;
        Some(Digest::new(*digest))
    }

    /// The keys of its leaves, in their order.
    pub(super) fn names(&self) -> impl DoubleEndedIterator<Item = &[u8]> {
        (0..self.len()).filter_map(|at| self.key(at))
    }

    /// Its leaves, in the order of their keys.
    pub(super) fn leaves(&self) -> impl DoubleEndedIterator<Item = (&[u8], Digest)> {
        (0..self.len()).filter_map(|at| Some((self.key(at)?, self.digest(at)?)))
    }

    /// Its leaves, with room for `more`.
    fn run(&self, more: usize) -> Run<'_> {
        let mut leaves = Vec::with_capacity(self.len().saturating_add(more));
        leaves.extend(self.leaves());
        Run(leaves)
    }

    /// Its outermost key on one side: the smallest on the left, the
    /// largest on the right.
    pub(super) fn outermost(&self, on: Side) -> Option<&[u8]> {
        self.key(match on {
            Side::Left => 0,
            Side::Right => self.len().checked_sub(1)?,
        })
    }

    /// Where the leaf of `key` is, or where it would go.
    pub(super) fn find(&self, key: &[u8]) -> Result<usize, usize> {
        for (at, held) in self.names().enumerate() {
            match held.cmp(key) {
                Ordering::Less => {}
                Ordering::Equal => return Ok(at),
                Ordering::Greater => return Err(at),
            }
        }
        Err(self.len())
    }

    /// The bunch that holds a leaf of `key`, which it does not hold, at
    /// `at` with its own leaves, and those cut from beside that one, the
    /// highest in the tree first: as many as it takes for each to hold no
    /// more than one may.
    pub(super) fn with(&self, at: usize, key: &[u8], digest: Digest) -> (Self, Vec<Cut<Self>>) {
        let mut run = self.run(1);
        run.0.insert(at.min(run.0.len()), (key, digest));
        let mut cut = Vec::new();
        while let Some((parting, left, right)) = run.halves() {
            let went = side(key, parting);
            let (mine, other) = match went {
                Side::Left => (left, right),
                Side::Right => (right, left),
            };
            cut.push((parting, went, other.bunch()));
            run = mine;
        }
        (run.bunch(), cut)
    }

    /// Its leaves, cut so that `stand` lies beside each part, the highest
    /// in the tree first, each with the side `stand` is on: `None` when
    /// they overlap.
    pub(super) fn beside(&self, stand: &Stand<'_>) -> Option<Vec<Cut<Self>>> {
        let mut run = self.run(0);
        let mut cut = Vec::new();
        loop {
            let at = split(run.0.first()?.0, stand.first())?;
            if stand.top().is_some_and(|top| at >= top) {
                return None;
            }
            let parted = run.parted().filter(|(parting, _, _)| *parting <= at);
            let Some((parting, left, right)) = parted else {
                cut.push((at, side(stand.first(), at), run.bunch()));
                return Some(cut);
            };
            let went = side(stand.first(), parting);
            let (mine, other) = match went {
                Side::Left => (left, right),
                Side::Right => (right, left),
            };
            cut.push((parting, went, other.bunch()));
            run = mine;
        }
    }

    /// It without the leaf at `at`, unless it holds no other.
    pub(super) fn without(&self, at: usize) -> Option<Self> {
        let mut run = Run(Vec::with_capacity(self.len()));
        let leaves = self.leaves().enumerate();
        run.0
            .extend(leaves.filter_map(|(held, leaf)| (held != at).then_some(leaf)));
        (!run.0.is_empty()).then(|| run.bunch())
    }

    /// Sets the digest of the leaf at `at`, and gives the one it replaced.
    pub(super) fn swap(&mut self, at: usize, digest: Digest) -> Option<Digest> {
        let place = self.place(at);
        let held = self.0.get_mut(place..)?.first_chunk_mut()?;
        Some(Digest::new(std::mem::replace(held, *digest.as_bytes())))
    }

    /// It and `after`, whose keys all come after its own, as one: unless
    /// they take more than half of what a bunch may hold, so that a leaf
    /// that comes and goes does not have them joined and cut each time.
    pub(super) fn joined(&self, after: &Self) -> Option<Self> {
        let mut run = self.run(after.len());
        run.0.extend(after.leaves());
        (run.0.len() <= FEW && run.keys() <= SHORT).then(|| run.bunch())
    }

    /// The hash of the tree over its leaves.
    pub(super) fn hash(&self) -> Option<Digest> {
        let leaves = self.leaves();
        grow(
            leaves.map(|(key, digest)| ((key, key), leaf(key, digest))),
            fork,
        )
    }
}

/// The key furthest towards `toward` among those of `keys`, in order, that
/// `wanted` names.
pub(super) fn furthest<'a>(
    mut keys: impl DoubleEndedIterator<Item = &'a [u8]>,
    wanted: impl Fn(&[u8]) -> bool,
    toward: Side,
) -> Option<&'a [u8]> {
    match toward {
        Side::Left => keys.find(|key| wanted(key)),
        Side::Right => keys.rfind(|key| wanted(key)),
    }
}

/// The part of a witness that shows those of `leaves`, all of a subtree's
/// in the order of their keys, whose keys are `shown`, and every other
/// subtree by its hash.
pub(super) fn cut_down<'a>(
    leaves: impl Iterator<Item = (&'a [u8], Digest)>,
    shown: impl Fn(&[u8]) -> bool,
) -> Option<Vec<Item>> {
    let leaves = leaves.map(|(key, digest)| {
        let item = if shown(key) {
            Item::Leaf(key.to_vec(), digest)
        } else {
            Item::Pruned(leaf(key, digest))
        };
        ((key, key), vec![item])
    });
    grow(leaves, |at, left, right| {
        match (left.as_slice(), right.as_slice()) {
            ([Item::Pruned(left)], [Item::Pruned(right)]) => {
                vec![Item::Pruned(fork(at, *left, *right))]
            }
            _ => [vec![Item::Fork(at)], left, right].concat(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{Bunch, FEW, KEYS, MOST, SHORT};
    use crate::merkle::Digest;
    use crate::merkle::bits::Side;
    use crate::merkle::witness::Item;

    fn digest(content: usize) -> Digest {
        Digest::of(&content.to_le_bytes())
    }

    /// A bunch of `keys`, in order, each with the digest of its place.
    fn bunch<K: AsRef<[u8]>>(keys: &[K]) -> Bunch {
        let mut bunch = Bunch::one(keys[0].as_ref(), digest(0));
        for (at, key) in keys.iter().enumerate().skip(1) {
            let (grown, cut) = bunch.with(at, key.as_ref(), digest(at));
            assert!(cut.is_empty(), "one bunch holds them");
            bunch = grown;
        }
        bunch
    }

    fn keys(bunch: &Bunch) -> Vec<Vec<u8>> {
        bunch.names().map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn a_bunch_gives_back_its_leaves() {
        let mut held = bunch(&["", "a", "abc", "b"]);
        assert_eq!(held.len(), 4, "all of them");
        assert_eq!(keys(&held), [&b""[..], b"a", b"abc", b"b"]);
        assert_eq!([held.find(b"a"), held.find(b"b")], [Ok(1), Ok(3)]);
        let missing = [held.find(b"ab"), held.find(b"ba")];
        assert_eq!(missing, [Err(2), Err(4)], "where they would go");
        assert_eq!(held.swap(2, digest(9)), Some(digest(2)));
        let digests: Vec<_> = (0..5).map(|at| held.digest(at)).collect();
        let expected = [
            Some(digest(0)),
            Some(digest(1)),
            Some(digest(9)),
            Some(digest(3)),
            None,
        ];
        assert_eq!(digests, expected);
        assert_eq!(held.outermost(Side::Left), Some(&b""[..]));
        assert_eq!(held.outermost(Side::Right), Some(&b"b"[..]));
        let short = |key: &[u8]| key.len() == 1;
        assert_eq!(
            super::furthest(held.names(), short, Side::Left),
            Some(&b"a"[..])
        );
        assert_eq!(
            super::furthest(held.names(), short, Side::Right),
            Some(&b"b"[..])
        );
    }

    #[test]
    fn a_full_bunch_is_cut_where_its_keys_part() {
        let full: Vec<[u8; 1]> = (0..MOST).map(|at| [u8::try_from(at).unwrap()]).collect();
        let held = bunch(&full);
        let (mine, cut) = held.with(MOST, &[0x80], digest(8));
        assert_eq!(keys(&mine), [[0x80]], "the new leaf is by itself");
        let [(at, went, other)] = cut.as_slice() else {
            panic!("cut once");
        };
        assert_eq!((*went, other.len()), (Side::Right, MOST));
        assert_eq!((at.byte(), at.bit()), (0, 1), "at the first bit");
    }

    #[test]
    fn keys_too_long_for_one_bunch_are_cut_until_each_fits() {
        let long = |last: u8| [vec![0; SHORT], vec![last]].concat();
        let held = bunch(&[long(0)]);
        let (mine, cut) = held.with(1, &long(1), digest(1));
        assert_eq!(keys(&mine), [long(1)]);
        assert_eq!(cut.len(), 1, "together they are too long");
    }

    #[test]
    fn a_key_of_any_length_gets_a_bunch() {
        let huge = vec![1; 100_000];
        let several = bunch(&[&[0][..], &[1, 0], &[1, 1]]);
        let (mine, cut) = several.with(3, &huge, digest(3));
        assert_eq!(keys(&mine), [huge], "a key of any length fits alone");
        let sizes: Vec<_> = cut.iter().map(|(.., bunch)| bunch.len()).collect();
        assert_eq!(sizes, [1, 1, 1], "from beside it, the highest first");
    }

    #[test]
    fn small_bunches_are_joined() {
        let half: Vec<[u8; 1]> = (0..FEW).map(|at| [u8::try_from(at).unwrap()]).collect();
        let (left, right) = half.split_at(1);
        let joined = bunch(left).joined(&bunch(right)).unwrap();
        assert_eq!(keys(&joined), half);
        assert_eq!([FEW * 2, SHORT * 2], [MOST, KEYS], "half of a bunch");
        let more = bunch(&[[0x80]]);
        assert_eq!(joined.joined(&more), None, "more than half of a bunch");
        let long = bunch(&[vec![9; SHORT]]);
        assert_eq!(bunch(left).joined(&long), None, "keys too long");
        let fits = bunch(&[vec![9; SHORT - 1]]);
        assert!(bunch(left).joined(&fits).is_some(), "half of the bytes");
    }

    #[test]
    fn a_leaf_leaves_its_bunch() {
        let held = bunch(&["a", "b", "c"]);
        let left = held.without(1).unwrap();
        assert_eq!(keys(&left), [b"a", b"c"]);
        assert_eq!(left.digest(1), Some(digest(2)), "with its digest");
        assert_eq!(bunch(&["a"]).without(0), None, "the last");
    }

    #[test]
    fn a_witness_shows_the_leaves_asked_for() {
        let held = bunch(&["a", "b", "c"]);
        let hash = held.hash().unwrap();
        assert_eq!(
            super::cut_down(held.leaves(), |_| false),
            Some(vec![Item::Pruned(hash)])
        );
        let shown = super::cut_down(held.leaves(), |key| key == b"c").unwrap();
        assert!(
            matches!(
                shown.as_slice(),
                [
                    Item::Fork(_),
                    Item::Pruned(_),
                    Item::Fork(_),
                    Item::Pruned(_),
                    Item::Leaf(..)
                ]
            ),
            "the others by their hashes: {shown:?}"
        );
    }
}
