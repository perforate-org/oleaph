//! Subtrees named by what a tree over them needs to know: their outermost
//! keys and their hash.

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::{Digest, fork, leaf};

/// A subtree of a [`Tree`](super::Tree), or a whole one, without its
/// inside: the keys it holds are all of those the tree holds from its
/// first to its last.
///
/// Subtrees that lie side by side make a larger one with [`Stand::over`],
/// so one who keeps the hashes of a few of them reads or hashes only
/// those that changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stand<'a> {
    first: &'a [u8],
    last: &'a [u8],
    hash: Digest,
    leaves: usize,
}

impl<'a> Stand<'a> {
    /// The subtree of `leaves` keys from `first` to `last` whose hash was
    /// found to be `hash` before.
    #[must_use]
    pub const fn known((first, last): (&'a [u8], &'a [u8]), leaves: usize, hash: Digest) -> Self {
        Self {
            first,
            last,
            hash,
            leaves,
        }
    }

    /// The subtree of one key, whose content has `digest`.
    #[must_use]
    pub fn leaf(key: &'a [u8], digest: Digest) -> Self {
        Self::known((key, key), 1, leaf(key, digest))
    }

    /// The subtree over `parts`, in the order of their keys: `None` when
    /// there are none, or they do not lie side by side in one tree, as
    /// when a key of one [belongs in](Self::takes) another.
    #[must_use]
    pub fn over(parts: impl IntoIterator<Item = Self>) -> Option<Self> {
        let parts: Vec<Self> = parts.into_iter().collect();
        let (first, last) = (parts.first()?.first, parts.last()?.last);
        let mut pairs = parts.iter().zip(parts.iter().skip(1));
        if !pairs.all(|(before, after)| before.is_beside(after)) {
            return None;
        }
        let leaves = parts.iter().map(|part| part.leaves).sum();
        let hashes = parts
            .iter()
            .map(|part| ((part.first, part.last), part.hash));
        Some(Self::known((first, last), leaves, grow(hashes, fork)?))
    }

    /// Whether `key` belongs in it: a tree that holds it keeps `key` below
    /// the branch at its top, or would.
    #[must_use]
    pub fn takes(&self, key: &[u8]) -> bool {
        match (split(self.first, key), self.top()) {
            (None, _) => true,
            (Some(at), Some(top)) => at >= top,
            (Some(_), None) => false,
        }
    }

    /// Whether it and `after`, whose keys all come after its own, are two
    /// subtrees of one tree.
    fn is_beside(&self, after: &Self) -> bool {
        let Some(at) = split(self.last, after.first) else {
            return false;
        };
        self.last < after.first
            && [self.top(), after.top()]
                .into_iter()
                .flatten()
                .all(|top| at < top)
    }

    /// The bit the branch at its top splits, unless it is one leaf.
    pub(super) fn top(&self) -> Option<Position> {
        split(self.first, self.last)
    }

    /// Its smallest key.
    #[must_use]
    pub const fn first(&self) -> &'a [u8] {
        self.first
    }

    /// Its largest key.
    #[must_use]
    pub const fn last(&self) -> &'a [u8] {
        self.last
    }

    /// Its hash: the root of a tree that holds its keys alone.
    #[must_use]
    pub const fn hash(&self) -> Digest {
        self.hash
    }

    /// How many keys it holds.
    #[must_use]
    pub const fn leaves(&self) -> usize {
        self.leaves
    }
}

/// How many of `leaves`, in the order of the keys that `key` gives them,
/// are on the left of the branch at the top of a tree over them: `None`
/// when they are one or none, below no branch.
///
/// A run of leaves cut there again and again falls into the subtrees of
/// the tree, whatever size each part is to have.
pub fn parting<T>(leaves: &[T], key: impl Fn(&T) -> &[u8]) -> Option<usize> {
    halves(leaves, key).map(|(_, left)| left)
}

/// [`parting`], with the bit the branch splits.
pub(super) fn halves<T>(leaves: &[T], key: impl Fn(&T) -> &[u8]) -> Option<(Position, usize)> {
    let at = split(key(leaves.first()?), key(leaves.last()?))?;
    let left = leaves.partition_point(|leaf| side(key(leaf), at) == Side::Left);
    Some((at, left))
}

/// Builds something of the tree over `parts` of it, each with its smallest
/// and its largest key, that lie side by side in the order of their keys:
/// from the parts up, `fork` making it of a branch from that of its two
/// sides.
pub(super) fn grow<'a, T>(
    parts: impl IntoIterator<Item = ((&'a [u8], &'a [u8]), T)>,
    fork: impl Fn(Position, T, T) -> T,
) -> Option<T> {
    let mut parts = parts.into_iter();
    let ((_, mut last), mut right) = parts.next()?;
    // The branches whose right side is still being built, each with its
    // left: every one splits a later bit than the one before.
    let mut open: Vec<(Position, T)> = Vec::with_capacity(8);
    for ((first, end), part) in parts {
        let at = split(last, first)?;
        while let Some((above, left)) = open.pop_if(|(above, _)| *above > at) {
            right = fork(above, left, right);
        }
        open.push((at, std::mem::replace(&mut right, part)));
        last = end;
    }
    while let Some((above, left)) = open.pop() {
        right = fork(above, left, right);
    }
    Some(right)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{Stand, parting};
    use crate::merkle::{Digest, Tree};

    fn digest(content: u8) -> Digest {
        Digest::of(&[content])
    }

    /// The subtree over `leaves`, one part for each.
    fn over(leaves: &[(Vec<u8>, Digest)]) -> Option<Stand<'_>> {
        Stand::over(leaves.iter().map(|(key, held)| Stand::leaf(key, *held)))
    }

    #[test]
    fn parts_out_of_order_or_of_no_tree_make_none() {
        let [a, b] = [Stand::leaf(b"a", digest(1)), Stand::leaf(b"b", digest(2))];
        assert_eq!(Stand::over([]), None, "nothing");
        assert_eq!(Stand::over([b, a]), None, "out of order");
        assert_eq!(Stand::over([a, a]), None, "twice");
        let wide = Stand::over([Stand::leaf(&[0], digest(1)), Stand::leaf(&[2], digest(1))]);
        let wide = wide.unwrap();
        assert!(wide.takes(&[1]), "between its keys");
        assert!(wide.takes(&[3]), "past its keys, below its branch");
        assert!(!wide.takes(&[4]), "not below it");
        assert_eq!(Stand::over([wide, Stand::leaf(&[3], digest(1))]), None);
        let after = Stand::over([wide, Stand::leaf(&[4], digest(1))]).unwrap();
        assert_eq!((after.first(), after.last()), (&[0][..], &[4][..]));
        assert_eq!(after.leaves(), 3, "all of both");
        let below = Stand::over([Stand::leaf(&[4], digest(1)), Stand::leaf(&[6], digest(1))]);
        let below = below.unwrap();
        assert_eq!(Stand::over([Stand::leaf(&[5], digest(1)), below]), None);
    }

    #[test]
    fn a_leaf_takes_its_own_key_alone() {
        let one = Stand::leaf(b"a", digest(1));
        assert!(one.takes(b"a"), "its own");
        assert!(!one.takes(b"aa"), "another");
    }

    proptest! {
        /// However the leaves of a tree are cut into subtrees, those make
        /// its root.
        #[test]
        fn subtrees_make_the_root_of_the_tree(
            held in proptest::collection::btree_map(
                proptest::collection::vec(0u8..3, 0..5),
                any::<u8>(),
                1..60,
            ),
            most in 1usize..9,
        ) {
            let held: BTreeMap<_, _> = held.into_iter().map(|(key, of)| (key, digest(of))).collect();
            let leaves: Vec<_> = held.into_iter().collect();
            let mut tree = Tree::new();
            for (key, of) in &leaves {
                let _new = tree.insert(key, *of);
            }
            prop_assert_eq!(over(&leaves).unwrap().hash(), tree.root());
            let mut parts = Vec::new();
            let mut pending = vec![leaves.as_slice()];
            while let Some(run) = pending.pop() {
                match parting(run, |(key, _)| key) {
                    Some(left) if run.len() > most => {
                        let (left, right) = run.split_at(left);
                        pending.extend([right, left]);
                    }
                    Some(_) | None => parts.push(over(run).unwrap()),
                }
            }
            prop_assert!(parts.iter().all(|part| part.leaves() <= most), "small");
            let whole = Stand::over(parts).unwrap();
            prop_assert_eq!(whole.hash(), tree.root());
            prop_assert_eq!(whole.leaves(), leaves.len());
        }
    }
}
