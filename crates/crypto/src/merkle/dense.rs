//! A Merkle tree over a dense run of leaves numbered from 0, such as the
//! pages of a partition of the graph: a binary tree as an array, each
//! level half the one below, rounded up, whose root names the count of
//! leaves too.
//!
//! A leaf's place is its number, so a proof names no keys: one who trusts
//! the root and knows the count learns the leaves a [`Branches`] shows
//! from the hashes of the subtrees beside them alone, and leaves that
//! share a branch share its hashes.
//!
//! ```
//! use std::collections::{BTreeMap, BTreeSet};
//!
//! use oleaph_crypto::merkle::Dense;
//!
//! let mut tree = Dense::default();
//! let pages: Vec<_> = (0..5_u32).map(|page| Dense::leaf(page, &[page as u8; 8])).collect();
//! tree.update(5, pages.iter().copied().enumerate().map(|(at, leaf)| (at as u32, leaf)));
//! let shown = BTreeSet::from([1, 4]);
//! let branches = tree.prove(&shown);
//! let leaves = BTreeMap::from([(1, pages[1]), (4, pages[4])]);
//! branches.verify(tree.root(), 5, &leaves)?;
//! # Ok::<(), oleaph_crypto::merkle::Invalid>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Write};
use std::sync::LazyLock;

use oleaph_codec::{DecodeError, Reader};

use crate::merkle::{Digest, Invalid};

/// The context of a leaf's hash: its number and its content.
const LEAF: &str = "oleaph-crypto 2026-12 dense leaf";
/// The context of a branch's hash: its two children.
const FORK: &str = "oleaph-crypto 2026-12 dense fork";
/// The context of the root's hash: the count of leaves and the top.
const ROOT: &str = "oleaph-crypto 2026-12 dense root";
/// The context of the hash of a place past the last leaf.
const VOID: &str = "oleaph-crypto 2026-12 dense void";

static LEAF_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(LEAF));
static FORK_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(FORK));
static ROOT_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(ROOT));

/// How many levels a tree of `u32` leaves has at most, the leaves' own
/// among them.
const LEVELS: usize = 33;

/// The hash of a subtree past the last leaf, at each level: a void at
/// the bottom, and a branch of two of the level below above it.
static VOIDS: LazyLock<Vec<Digest>> = LazyLock::new(|| {
    let bottom = Digest::new(*blake3::Hasher::new_derive_key(VOID).finalize().as_bytes());
    std::iter::successors(Some(bottom), |&below| Some(fork(below, below)))
        .take(LEVELS)
        .collect()
});

/// The hash of a subtree past the last leaf at `level`.
fn void(level: usize) -> Digest {
    VOIDS.get(level).copied().unwrap_or(Digest::new([0; 32]))
}

/// The hash of a branch over `left` and `right`.
fn fork(left: Digest, right: Digest) -> Digest {
    let mut hasher = blake3::Hasher::clone(&FORK_HASHER);
    let _hasher = hasher.update(left.as_bytes()).update(right.as_bytes());
    Digest::new(*hasher.finalize().as_bytes())
}

/// The root of a tree of `count` leaves whose top is `top`.
fn rooted(count: u32, top: Digest) -> Digest {
    let mut hasher = blake3::Hasher::clone(&ROOT_HASHER);
    let _hasher = hasher.update(&count.to_le_bytes()).update(top.as_bytes());
    Digest::new(*hasher.finalize().as_bytes())
}

/// The lengths of a tree's levels of `count` leaves, from the leaves up
/// to the one at the top: one empty level for no leaves.
fn lengths(count: u32) -> impl Iterator<Item = usize> {
    let leaves = usize::try_from(count).unwrap_or(usize::MAX);
    std::iter::successors(Some(leaves), |&below| {
        (below > 1).then(|| below.div_ceil(2))
    })
    .take(LEVELS)
}

/// A Merkle tree over leaves `0..count`, each level kept, so that a
/// change re-hashes the branches above the leaves it changed alone.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Dense {
    /// The leaves, then each level above, to the one at the top.
    levels: Vec<Vec<Digest>>,
}

impl fmt::Debug for Dense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dense")
            .field("count", &self.count())
            .field("root", &self.root())
            .finish()
    }
}

impl Dense {
    /// The hash of leaf `number`, which holds `content`.
    #[must_use]
    pub fn leaf(number: u32, content: &[u8]) -> Digest {
        let mut hasher = blake3::Hasher::clone(&LEAF_HASHER);
        let _hasher = hasher.update(&number.to_le_bytes()).update(content);
        Digest::new(*hasher.finalize().as_bytes())
    }

    /// How many leaves it has.
    #[must_use]
    pub fn count(&self) -> u32 {
        let leaves = self.levels.first().map_or(0, Vec::len);
        u32::try_from(leaves).unwrap_or(u32::MAX)
    }

    /// The root: the count of leaves and the hash at the top.
    #[must_use]
    pub fn root(&self) -> Digest {
        let top = self
            .levels
            .last()
            .and_then(|top| top.first())
            .copied()
            .unwrap_or_else(|| void(0));
        rooted(self.count(), top)
    }

    /// Makes it `count` leaves, with `leaves` (number and hash) in place
    /// of what it held there, and re-hashes the branches above them. A
    /// leaf it did not have before must be among `leaves`; one past
    /// `count` is ignored.
    pub fn update(&mut self, count: u32, leaves: impl IntoIterator<Item = (u32, Digest)>) {
        let lengths: Vec<usize> = lengths(count).collect();
        self.levels.resize_with(lengths.len(), Vec::new);
        let mut changed = BTreeSet::new();
        if let (Some(nodes), Some(&length)) = (self.levels.first_mut(), lengths.first()) {
            resize(nodes, length, 0, &mut changed);
            changed.extend(leaves.into_iter().filter_map(|(number, digest)| {
                let at = usize::try_from(number).ok()?;
                *nodes.get_mut(at)? = digest;
                Some(at)
            }));
        }
        for (level, &length) in lengths.iter().enumerate().skip(1) {
            let (low, high) = self.levels.split_at_mut(level);
            let (Some(below), Some(nodes)) = (low.last(), high.first_mut()) else {
                break;
            };
            let mut parents = changed.iter().map(|&at| up(at)).collect();
            resize(nodes, length, level, &mut parents);
            for &at in &parents {
                let hash = fork(child(below, at, 0, level), child(below, at, 1, level));
                nodes.get_mut(at).into_iter().for_each(|slot| *slot = hash);
            }
            changed = parents;
        }
    }

    /// The hashes beside the leaves `shown` on their way to the root,
    /// which show them: see [`Branches::verify`].
    #[must_use]
    pub fn prove(&self, shown: &BTreeSet<u32>) -> Branches {
        let mut known: BTreeSet<usize> = shown
            .iter()
            .filter_map(|&number| usize::try_from(number).ok())
            .collect();
        let mut siblings = Vec::new();
        for nodes in &self.levels {
            // A place past the level's end is a void, which the
            // verifier knows: only the hashes of places it has are sent.
            siblings.extend(
                known
                    .iter()
                    .map(|&at| at ^ 1)
                    .filter(|beside| !known.contains(beside))
                    .filter_map(|beside| nodes.get(beside).copied()),
            );
            known = known.iter().map(|&at| up(at)).collect();
        }
        Branches { siblings }
    }
}

/// Sets `nodes`, a level `level` up, to `length` places, a void in each
/// new one, and notes in `changed` each place from the last one both
/// lengths share on, when the length changes.
fn resize(nodes: &mut Vec<Digest>, length: usize, level: usize, changed: &mut BTreeSet<usize>) {
    let was = nodes.len();
    nodes.resize(length, void(level));
    if was != length {
        changed.extend(was.min(length).saturating_sub(1)..length);
    }
}

/// The place above `at`, a level up.
const fn up(at: usize) -> usize {
    at >> 1
}

/// The branch over place `at`, whose hash is `hash`, and the place
/// beside it, whose hash is `other`.
fn beside_of(at: usize, hash: Digest, other: Digest) -> Digest {
    if at & 1 == 0 {
        fork(hash, other)
    } else {
        fork(other, hash)
    }
}

/// Child `side` (0 left, 1 right) of place `at` of the level above
/// `below`, a level `level` up: a void past its end.
fn child(below: &[Digest], at: usize, side: usize, level: usize) -> Digest {
    below
        .get(at.saturating_mul(2).saturating_add(side))
        .copied()
        .unwrap_or_else(|| void(level.saturating_sub(1)))
}

/// The hashes beside some leaves of a [`Dense`] tree on their way to its
/// root: from the bottom level up, and at each level in the order of the
/// places they are beside.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Branches {
    siblings: Vec<Digest>,
}

impl Branches {
    /// Checks that `leaves`, by number, are leaves of the tree of `count`
    /// leaves whose root is `root`.
    ///
    /// # Errors
    ///
    /// [`Invalid::Shape`] when a leaf is past `count`, there is no leaf
    /// to show of a tree that has some, or the hashes are too few or too
    /// many; [`Invalid::Root`] when they name another root.
    pub fn verify(
        &self,
        root: Digest,
        count: u32,
        leaves: &BTreeMap<u32, Digest>,
    ) -> Result<(), Invalid> {
        let mut known = BTreeMap::new();
        for (&number, &hash) in leaves {
            if number >= count {
                return Err(Invalid::Shape);
            }
            let _new = known.insert(usize::try_from(number).map_err(|_| Invalid::Shape)?, hash);
        }
        let mut siblings = self.siblings.iter().copied();
        for (level, length) in lengths(count).enumerate() {
            if length <= 1 {
                break;
            }
            let mut above = BTreeMap::new();
            for (&at, &hash) in &known {
                let beside = at ^ 1;
                let other = match known.get(&beside) {
                    Some(&other) => other,
                    None if beside < length => siblings.next().ok_or(Invalid::Shape)?,
                    None => void(level),
                };
                let _hash = above.insert(up(at), beside_of(at, hash, other));
            }
            known = above;
        }
        if siblings.next().is_some() {
            return Err(Invalid::Shape);
        }
        let top = match (count, known.first_key_value()) {
            (0, None) => void(0),
            (0, Some(_)) | (_, None) => return Err(Invalid::Shape),
            (_, Some((_, &top))) => top,
        };
        if rooted(count, top) == root {
            Ok(())
        } else {
            Err(Invalid::Root)
        }
    }

    /// Writes the count of hashes, `u32`, then each.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than `u32::MAX` hashes.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.siblings.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.siblings
            .iter()
            .try_for_each(|hash| out.write_all(hash.as_bytes()))
    }

    /// Reads what [`Branches::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut siblings = Vec::new();
        for _ in 0..count {
            siblings.push(Digest::new(reader.read()?));
        }
        Ok(Self { siblings })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Leaf `number` of a tree whose leaves are `seed` on.
    fn hash(seed: u8, number: u32) -> Digest {
        Dense::leaf(number, &[seed, number.to_le_bytes()[0]])
    }

    /// A tree built at once of `count` leaves of `seed`.
    fn fresh(count: u32, seed: u8) -> Dense {
        let mut tree = Dense::default();
        tree.update(count, (0..count).map(|number| (number, hash(seed, number))));
        tree
    }

    /// The leaves `shown` of a tree of `seed`, by number.
    fn leaves(shown: &BTreeSet<u32>, seed: u8) -> BTreeMap<u32, Digest> {
        shown
            .iter()
            .map(|&number| (number, hash(seed, number)))
            .collect()
    }

    #[test]
    fn a_tree_of_no_leaves_has_a_root_too() {
        let tree = Dense::default();
        assert_eq!(tree.count(), 0, "empty");
        assert_eq!(tree.root(), fresh(0, 1).root(), "the same however made");
        assert_ne!(tree.root(), fresh(1, 1).root(), "not one of one leaf");
        let none = tree.prove(&BTreeSet::new());
        assert_eq!(none.verify(tree.root(), 0, &BTreeMap::new()), Ok(()));
        assert_eq!(
            none.verify(fresh(1, 1).root(), 1, &BTreeMap::new()),
            Err(Invalid::Shape),
            "a tree with leaves shows one"
        );
    }

    #[test]
    fn the_root_names_the_count() {
        let mut short = fresh(3, 1);
        short.update(3, []);
        let mut long = short.clone();
        long.update(4, [(3, void(0))]);
        assert_ne!(short.root(), long.root(), "a void past the end is no leaf");
        let shown = BTreeSet::from([0]);
        assert!(
            short
                .prove(&shown)
                .verify(short.root(), 4, &leaves(&shown, 1))
                .is_err(),
            "nor is the count another"
        );
    }

    #[test]
    fn a_tree_is_shown_by_its_count_and_root_alone() {
        let tree = fresh(3, 1);
        assert_eq!(
            format!("{tree:?}"),
            format!("Dense {{ count: 3, root: {:?} }}", tree.root())
        );
    }

    #[test]
    fn a_place_past_the_end_is_a_subtree_of_voids() {
        // Five leaves and three voids after them make the tree of eight
        // whose top is the same: past the end, each level is a branch of
        // two voids of the level below, up to the top.
        let short = fresh(5, 1);
        let mut padded = fresh(5, 1);
        padded.update(8, (5..8).map(|number| (number, void(0))));
        let top = |tree: &Dense| tree.levels.last().and_then(|top| top.first()).copied();
        assert_eq!(short.levels.len(), 4, "three levels above the leaves");
        assert_eq!(top(&short), top(&padded), "the same top");
        assert_ne!(short.root(), padded.root(), "though not the same count");
    }

    proptest! {
        #[test]
        fn a_tree_changed_is_the_tree_made_afresh(
            count in 0_u32..70,
            later in 0_u32..70,
            changed in proptest::collection::btree_set(0_u32..70, 0..8),
        ) {
            let mut tree = fresh(count, 1);
            // The leaves it did not have, and those changed, take seed 2.
            let mut made = fresh(later, 1);
            let new: Vec<_> = (count..later)
                .chain(changed.iter().copied().filter(|&number| number < later))
                .map(|number| (number, hash(2, number)))
                .collect();
            made.update(later, new.iter().copied());
            tree.update(later, new.iter().copied());
            let mut afresh = Dense::default();
            let mut all: BTreeMap<u32, Digest> =
                (0..later).map(|number| (number, hash(1, number))).collect();
            all.extend(new);
            afresh.update(later, all);
            prop_assert_eq!(tree.root(), afresh.root());
            prop_assert_eq!(made.root(), afresh.root());
            prop_assert_eq!(tree.count(), later);
        }

        #[test]
        fn a_proof_shows_its_leaves_and_no_others(
            count in 1_u32..70,
            shown in proptest::collection::btree_set(0_u32..70, 1..6),
            forged in any::<prop::sample::Index>(),
        ) {
            let shown: BTreeSet<u32> = shown.into_iter().map(|number| number.checked_rem(count).unwrap_or(0)).collect();
            let tree = fresh(count, 1);
            let branches = tree.prove(&shown);
            let right = leaves(&shown, 1);
            prop_assert_eq!(branches.verify(tree.root(), count, &right), Ok(()));
            let mut bytes = Vec::new();
            branches.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(&Branches::decode(&mut reader).unwrap(), &branches);
            // Another leaf's content in place of one shown.
            let mut wrong = right.clone();
            let number = *forged.get(&shown.iter().copied().collect::<Vec<_>>());
            let _old = wrong.insert(number, hash(2, number));
            prop_assert_eq!(
                branches.verify(tree.root(), count, &wrong),
                Err(Invalid::Root)
            );
            // A hash beside taken away, or one too many.
            if let Some(mut fewer) = (!branches.siblings.is_empty()).then(|| branches.clone()) {
                let _gone = fewer.siblings.pop();
                prop_assert_eq!(fewer.verify(tree.root(), count, &right), Err(Invalid::Shape));
            }
            let mut more = branches.clone();
            more.siblings.push(void(0));
            prop_assert_eq!(more.verify(tree.root(), count, &right), Err(Invalid::Shape));
        }
    }
}
