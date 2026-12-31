//! Subtrees named by what a tree over them needs to know: their outermost
//! keys and their hash.

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::{Digest, fork, leaf};

/// The keys that belong in a subtree: those a tree that holds them keeps
/// below the branch at the subtree's top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach<'a> {
    first: &'a [u8],
    /// The bit the branch at the top splits, unless the subtree is one
    /// leaf.
    top: Option<Position>,
}

impl<'a> Reach<'a> {
    /// That of the subtree whose keys run from `first` to `last`.
    #[must_use]
    pub fn new(first: &'a [u8], last: &'a [u8]) -> Self {
        Self {
            first,
            top: split(first, last),
        }
    }

    /// Whether `key` belongs in it.
    #[must_use]
    pub fn takes(&self, key: &[u8]) -> bool {
        match (split(self.first, key), self.top) {
            (None, _) => true,
            (Some(at), Some(top)) => at >= top,
            (Some(_), None) => false,
        }
    }

    /// Whether it is the reach of a subtree at or above the one `below` is
    /// of: every key that belongs in that belongs in it too.
    #[must_use]
    pub fn covers(&self, below: &Self) -> bool {
        self.takes(below.first)
            && below
                .top
                .is_none_or(|other| self.top.is_some_and(|top| top <= other))
    }

    /// The smallest key that belongs in it, held or not. Those that do are
    /// side by side: from this one on to before the first that does not.
    #[must_use]
    pub fn smallest(&self) -> Vec<u8> {
        self.top.map_or_else(
            || self.first.to_vec(),
            |top| cut_off(self.first, top.byte(), top.bit().checked_sub(1)),
        )
    }

    /// Whether every key that belongs in it, held or not, is `start` or
    /// after it, and before `end` if there is one: `first` is.
    #[must_use]
    pub fn is_within(&self, start: &[u8], end: Option<&[u8]>) -> bool {
        start <= self.smallest().as_slice() && end.is_none_or(|end| !self.takes(end))
    }
}

/// The smallest key that starts as `key` does up to byte `whole`, and there
/// has the same first `bits` bits of a byte, or no byte with none.
fn cut_off(key: &[u8], whole: u32, bits: Option<u8>) -> Vec<u8> {
    let whole = usize::try_from(whole).unwrap_or(usize::MAX);
    let mut cut = key.get(..whole).unwrap_or(key).to_vec();
    if let Some(bits) = bits {
        let low = u8::MAX.checked_shr(u32::from(bits)).unwrap_or(0);
        cut.extend(key.get(whole).map(|byte| byte & !low));
    }
    cut
}

/// The smallest key on the right of the branch that parts `left` from
/// `right`, a larger key: after the one, and no larger than the other.
#[must_use]
pub fn between(left: &[u8], right: &[u8]) -> Vec<u8> {
    split(left, right).map_or_else(
        || right.to_vec(),
        // The first bit of a byte's group says that there is a byte.
        |at| cut_off(right, at.byte(), Some(at.bit())),
    )
}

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
        let mut before: Option<(&[u8], Option<Position>)> = None;
        for part in &parts {
            let top = part.top();
            if before.is_some_and(|before| seam(before, (part.first, top)).is_none()) {
                return None;
            }
            before = Some((part.last, top));
        }
        let leaves = parts.iter().map(|part| part.leaves).sum();
        let hashes = parts
            .iter()
            .map(|part| ((part.first, part.last), part.hash));
        Some(Self::known((first, last), leaves, grow(hashes, fork)?))
    }

    /// The keys that belong in it.
    #[must_use]
    pub fn reach(&self) -> Reach<'a> {
        Reach::new(self.first, self.last)
    }

    /// Whether `key` belongs in it: a tree that holds it keeps `key` below
    /// the branch at its top, or would.
    #[must_use]
    pub fn takes(&self, key: &[u8]) -> bool {
        self.reach().takes(key)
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

/// The bit that parts two subtrees of one tree, all keys of the one before
/// those of the other: the one has the largest key `last`, the other the
/// smallest `first`, each with the bit the branch at its top splits, if it
/// has one. `None` when they do not lie so.
///
/// They do when a branch above both parts them. It splits a bit before
/// theirs, or a key of the one would belong in the other.
pub(super) fn seam(
    (last, top): (&[u8], Option<Position>),
    (first, other): (&[u8], Option<Position>),
) -> Option<Position> {
    split(last, first).filter(|at| {
        let is_above = |of: Option<Position>| of.is_none_or(|of| at.cmp(&of).is_lt());
        side(first, *at) == Side::Right && is_above(top) && is_above(other)
    })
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

/// Cuts `leaves` into the fewest subtrees of the tree over it that `fits`
/// says are small enough, or are one leaf, in the order of their keys.
pub fn cut<T>(leaves: &[T], key: impl Fn(&T) -> &[u8], fits: impl Fn(&[T]) -> bool) -> Vec<&[T]> {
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

/// [`parting`], with the bit the branch splits.
pub(super) fn halves<T>(leaves: &[T], key: impl Fn(&T) -> &[u8]) -> Option<(Position, usize)> {
    let at = split(key(leaves.first()?), key(leaves.last()?))?;
    let left = leaves.partition_point(|leaf| side(key(leaf), at) == Side::Left);
    Some((at, left))
}

/// Something of a tree, built from the parts up as they come, in the order
/// of their keys.
pub(super) struct Growing<T> {
    /// The branches whose right side is still being built, each with its
    /// left: every one splits a later bit than the one before.
    open: Vec<(Position, T)>,
    right: T,
}

impl<T> Growing<T> {
    /// Of the `first` part alone.
    pub(super) fn new(first: T) -> Self {
        Self {
            open: Vec::with_capacity(8),
            right: first,
        }
    }

    /// With `part` after the last, which a branch at `at` parts from it.
    /// `fork` makes that of a branch from that of its two sides.
    pub(super) fn push(
        mut self,
        at: Position,
        part: T,
        fork: &mut impl FnMut(Position, T, T) -> T,
    ) -> Self {
        while let Some((above, left)) = self.open.pop_if(|(above, _)| (*above).cmp(&at).is_gt()) {
            self.right = fork(above, left, self.right);
        }
        self.open.push((at, self.right));
        self.right = part;
        self
    }

    /// That of the whole.
    pub(super) fn finish(mut self, fork: &mut impl FnMut(Position, T, T) -> T) -> T {
        while let Some((above, left)) = self.open.pop() {
            self.right = fork(above, left, self.right);
        }
        self.right
    }
}

/// Builds something of the tree over `parts` of it, each with its smallest
/// and its largest key, that lie side by side in the order of their keys:
/// `fork` makes that of a branch from that of its two sides.
pub(super) fn grow<'a, T>(
    parts: impl IntoIterator<Item = ((&'a [u8], &'a [u8]), T)>,
    mut fork: impl FnMut(Position, T, T) -> T,
) -> Option<T> {
    let mut parts = parts.into_iter();
    let ((_, mut last), leftmost) = parts.next()?;
    let mut growing = Growing::new(leftmost);
    for ((first, end), part) in parts {
        growing = growing.push(split(last, first)?, part, &mut fork);
        last = end;
    }
    Some(growing.finish(&mut fork))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{Reach, Stand, between, cut};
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
    fn nothing_is_cut_into_nothing() {
        let none: [Vec<u8>; 0] = [];
        assert!(cut(&none, |key| key, |_| true).is_empty());
        assert!(cut(&none, |key| key, |_| false).is_empty());
    }

    #[test]
    fn a_leaf_takes_its_own_key_alone() {
        let one = Stand::leaf(b"a", digest(1));
        assert!(one.takes(b"a"), "its own");
        assert!(!one.takes(b"aa"), "another");
    }

    /// Every key of up to two bytes.
    fn short() -> impl Iterator<Item = Vec<u8>> {
        let one = (0..=u8::MAX).map(|a| vec![a]);
        let two = (0..=u16::MAX).map(|both| both.to_be_bytes().to_vec());
        std::iter::once(Vec::new()).chain(one).chain(two)
    }

    /// Keys of up to two bytes, often close to one another.
    fn near() -> impl Strategy<Value = Vec<u8>> {
        let byte = prop_oneof![0u8..4, Just(0x7f), Just(0x80), 0xfeu8..=0xff, any::<u8>()];
        proptest::collection::vec(byte, 0..3)
    }

    proptest! {
        /// What belongs in a subtree is within bounds when each key that
        /// does is.
        #[test]
        fn a_reach_is_within_what_its_keys_are_in(
            [first, last] in [near(), near()],
            bound in near(),
        ) {
            prop_assume!(first <= last);
            let reach = Reach::new(&first, &last);
            let taken: Vec<_> = short().filter(|key| reach.takes(key)).collect();
            let from = taken.iter().all(|key| *key >= bound);
            prop_assert_eq!(reach.is_within(&bound, None), from);
            if bound > last {
                let below = taken.iter().all(|key| *key < bound);
                prop_assert_eq!(reach.is_within(&[], Some(&bound)), below);
            }
        }

        /// One reach covers another when it takes all the keys that takes.
        #[test]
        fn a_reach_covers_those_whose_keys_it_takes(ends in proptest::array::uniform4(near())) {
            let [a, b, c, d] = &ends;
            prop_assume!(a <= b && c <= d);
            let (reach, below) = (Reach::new(a, b), Reach::new(c, d));
            let takes = short().filter(|key| below.takes(key)).all(|key| reach.takes(&key));
            // Of one key of two bytes, what goes on after it is told by none
            // of the keys tried.
            let longer = |key: &[u8]| [key, &[0]].concat();
            let takes = takes && (!below.takes(&longer(c)) || reach.takes(&longer(c)));
            prop_assert_eq!(reach.covers(&below), takes);
        }

        /// The keys from the one between two on are those on the right of
        /// the branch that parts the two.
        #[test]
        fn a_key_between_is_where_the_right_side_starts([left, right] in [near(), near()]) {
            prop_assume!(left < right);
            let between = between(&left, &right);
            for key in short().filter(|key| (&left..=&right).contains(&key)) {
                let parted = Reach::new(&left, &key).takes(&right);
                prop_assert_eq!(parted, key >= between, "{:?} {:?}", key, between);
            }
        }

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
            let parts = cut(&leaves, |(key, _)| key, |run| run.len() <= most);
            prop_assert_eq!(parts.len() == 1, leaves.len() <= most, "no more than it takes");
            let parts: Vec<_> = parts.into_iter().map(|run| over(run).unwrap()).collect();
            prop_assert!(parts.iter().all(|part| part.leaves() <= most), "small");
            let whole = Stand::over(parts).unwrap();
            prop_assert_eq!(whole.hash(), tree.root());
            prop_assert_eq!(whole.leaves(), leaves.len());
        }
    }
}
