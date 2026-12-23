//! A few leaves that lie side by side in a [`Tree`](super::Tree), in one
//! run of bytes.
//!
//! The branches between them are not kept: their places follow from the
//! keys, and their hashes are made again from the few leaves below when
//! one of them changed or a witness shows some of them.

use std::cmp::Ordering;

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::witness::Item;
use crate::merkle::{Digest, fork, leaf};

/// How many leaves a bunch holds at most.
const MOST: usize = 8;

/// How many bytes the keys of a bunch of several leaves take together at
/// most, so that a write into it copies few.
const KEYS: usize = 512;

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

/// The bunches a bunch became as a leaf came to it.
pub(super) struct Grown {
    /// The one that holds the new leaf.
    pub(super) bunch: Bunch,
    /// Those cut from it, the one highest in the tree first.
    pub(super) cut: Vec<Cut>,
}

/// A bunch cut from beside another.
pub(super) struct Cut {
    /// Where the keys of the two part.
    pub(super) at: Position,
    /// The side the other one is on.
    pub(super) went: Side,
    pub(super) bunch: Bunch,
}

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
        if self.fits() {
            return None;
        }
        let ((first, _), (last, _)) = (self.0.first()?, self.0.last()?);
        let at = split(first, last)?;
        let left = self.0.partition_point(|(key, _)| side(key, at) == Side::Left);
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
        self.len().saturating_sub(1).saturating_mul(END).saturating_add(1)
    }

    /// Its keys, one after another.
    fn keys(&self) -> &[u8] {
        let heads = self.len().saturating_mul(DIGEST).saturating_add(self.digests());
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

    /// Sets the digest of the leaf at `at`.
    pub(super) fn set(&mut self, at: usize, digest: Digest) {
        let place = self.place(at);
        if let Some(held) = self.0.get_mut(place..).and_then(<[u8]>::first_chunk_mut) {
            *held = *digest.as_bytes();
        }
    }

    /// The keys of its leaves, in their order.
    fn names(&self) -> impl DoubleEndedIterator<Item = &[u8]> {
        (0..self.len()).filter_map(|at| self.key(at))
    }

    /// Its leaves, in the order of their keys.
    fn leaves(&self) -> impl DoubleEndedIterator<Item = (&[u8], Digest)> {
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

    /// Its key furthest towards `toward` among those that `wanted` names.
    pub(super) fn furthest(
        &self,
        wanted: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Option<&[u8]> {
        let mut keys = self.names();
        match toward {
            Side::Left => keys.find(|key| wanted(key)),
            Side::Right => keys.rfind(|key| wanted(key)),
        }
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

    /// What it becomes with a leaf of `key`, which it does not hold, at
    /// `at`: as many bunches as it takes for each to hold no more than
    /// one may.
    pub(super) fn with(&self, at: usize, key: &[u8], digest: Digest) -> Grown {
        let mut run = self.run(1);
        run.0.insert(at.min(run.0.len()), (key, digest));
        let mut cut = Vec::new();
        while let Some((at, left, right)) = run.halves() {
            let went = side(key, at);
            let (mine, other) = match went {
                Side::Left => (left, right),
                Side::Right => (right, left),
            };
            let bunch = other.bunch();
            cut.push(Cut { at, went, bunch });
            run = mine;
        }
        Grown {
            bunch: run.bunch(),
            cut,
        }
    }

    /// It without the leaf at `at`, unless it holds no other.
    pub(super) fn without(&self, at: usize) -> Option<Self> {
        let mut run = self.run(0);
        if at < run.0.len() {
            let _gone = run.0.remove(at);
        }
        (!run.0.is_empty()).then(|| run.bunch())
    }

    /// It and `after`, whose keys all come after its own, as one: unless
    /// they take more than half of what a bunch may hold, so that a leaf
    /// that comes and goes does not have them joined and cut each time.
    pub(super) fn joined(&self, after: &Self) -> Option<Self> {
        let mut run = self.run(after.len());
        run.0.extend(after.leaves());
        (run.0.len() <= MOST / 2 && run.keys() <= KEYS / 2).then(|| run.bunch())
    }

    /// Builds something of the tree over its leaves, from the leaves up.
    fn build<T>(
        &self,
        leaf: impl Fn(&[u8], Digest) -> T,
        fork: impl Fn(Position, T, T) -> T,
    ) -> Option<T> {
        let mut leaves = self.leaves();
        let (mut last, digest) = leaves.next()?;
        let mut right = leaf(last, digest);
        // The branches whose right side is still being built, each with its
        // left: every one splits a later bit than the one before.
        let mut open: Vec<(Position, T)> = Vec::with_capacity(self.len());
        for (key, digest) in leaves {
            let at = split(last, key)?;
            while let Some((above, left)) = open.pop_if(|(above, _)| *above > at) {
                right = fork(above, left, right);
            }
            open.push((at, right));
            right = leaf(key, digest);
            last = key;
        }
        while let Some((above, left)) = open.pop() {
            right = fork(above, left, right);
        }
        Some(right)
    }

    /// The hash of the tree over its leaves.
    pub(super) fn hash(&self) -> Option<Digest> {
        self.build(leaf, fork)
    }

    /// The part of a witness that shows its leaves whose keys are `shown`,
    /// and every other subtree by its hash.
    pub(super) fn witness(&self, shown: impl Fn(&[u8]) -> bool) -> Option<Vec<Item>> {
        self.build(
            |key, digest| {
                if shown(key) {
                    vec![Item::Leaf(key.to_vec(), digest)]
                } else {
                    vec![Item::Pruned(leaf(key, digest))]
                }
            },
            |at, left, right| match (left.as_slice(), right.as_slice()) {
                ([Item::Pruned(left)], [Item::Pruned(right)]) => {
                    vec![Item::Pruned(fork(at, *left, *right))]
                }
                _ => [vec![Item::Fork(at)], left, right].concat(),
            },
        )
    }
}
