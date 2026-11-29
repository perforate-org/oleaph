//! Witnesses: a tree cut down to what a range of keys needs, and how one
//! who trusts the root checks it.

use std::cmp::Ordering;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::merkle::bits::{Position, Side, against};
use crate::merkle::{Digest, empty, fork, leaf};

/// One node of a witness, as it is written: a node's own parts, with its
/// children after it, the left first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    /// The tree holds nothing; the whole witness.
    Empty,
    /// A subtree cut off, named by its hash.
    Pruned(Digest),
    /// A key and its digest.
    Leaf(Vec<u8>, Digest),
    /// A branch at a bit; its two subtrees follow.
    Fork(Position),
}

impl Item {
    const EMPTY: u8 = 0;
    const PRUNED: u8 = 1;
    const LEAF: u8 = 2;
    const FORK: u8 = 3;
}

/// A tree cut down to what shows the keys it holds in a range: see
/// [`Tree::witness`](crate::merkle::Tree::witness) and [`Witness::verify`].
#[derive(Clone, PartialEq, Eq)]
pub struct Witness {
    items: Vec<Item>,
}

impl fmt::Debug for Witness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Witness")
            .field("nodes", &self.items.len())
            .finish()
    }
}

/// Why a witness does not show what was asked of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Invalid {
    /// Its nodes do not make one tree.
    Shape,
    /// It names another root than the one trusted.
    Root,
    /// A subtree it cut off may hold keys in the range.
    Hidden,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Shape => "the witness is not one tree",
            Self::Root => "the witness names another root",
            Self::Hidden => "the witness hides part of the range",
        })
    }
}

impl std::error::Error for Invalid {}

/// A node of a witness as checking it goes, bottom up: its hash, and a
/// key under it unless it was cut off.
struct Checked<'w> {
    hash: Digest,
    known: Option<&'w [u8]>,
}

impl Witness {
    pub(crate) const fn new(items: Vec<Item>) -> Self {
        Self { items }
    }

    /// Checks that this is a witness for `range` of the tree whose root
    /// is `root`, and gives every key that tree holds in `range`, in
    /// order, with its digest.
    ///
    /// # Errors
    ///
    /// [`Invalid`] when the witness is not of a tree with that root, or
    /// does not show all of `range`.
    pub fn verify(
        &self,
        root: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Result<Vec<(&[u8], Digest)>, Invalid> {
        let span = Span::new(range);
        if let [Item::Empty] = self.items.as_slice() {
            return if root == empty() {
                Ok(Vec::new())
            } else {
                Err(Invalid::Root)
            };
        }
        let mut stack: Vec<Checked<'_>> = Vec::new();
        for item in self.items.iter().rev() {
            let checked = match item {
                Item::Empty => return Err(Invalid::Shape),
                Item::Pruned(hash) => Checked {
                    hash: *hash,
                    known: None,
                },
                Item::Leaf(key, digest) => Checked {
                    hash: leaf(key, *digest),
                    known: Some(key),
                },
                Item::Fork(at) => {
                    let left = stack.pop().ok_or(Invalid::Shape)?;
                    let right = stack.pop().ok_or(Invalid::Shape)?;
                    branch(&span, *at, &left, &right)?
                }
            };
            stack.push(checked);
        }
        let top = stack.pop().ok_or(Invalid::Shape)?;
        if !stack.is_empty() {
            return Err(Invalid::Shape);
        }
        if top.hash != root {
            return Err(Invalid::Root);
        }
        if span.is_empty() {
            return Ok(Vec::new());
        }
        if top.known.is_none() {
            return Err(Invalid::Hidden);
        }
        Ok(self
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Leaf(key, digest) => span.contains(key).then_some((key.as_slice(), *digest)),
                Item::Empty | Item::Pruned(_) | Item::Fork(_) => None,
            })
            .collect())
    }

    /// Writes the witness.
    ///
    /// # Errors
    ///
    /// When `out` fails, or the witness is too large for its prefixes.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.items.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for item in &self.items {
            match item {
                Item::Empty => out.write_all(&[Item::EMPTY])?,
                Item::Pruned(hash) => {
                    out.write_all(&[Item::PRUNED])?;
                    out.write_all(hash.as_bytes())?;
                }
                Item::Leaf(key, digest) => {
                    out.write_all(&[Item::LEAF])?;
                    put_bytes(out, key)?;
                    out.write_all(digest.as_bytes())?;
                }
                Item::Fork(at) => {
                    out.write_all(&[Item::FORK])?;
                    out.write_all(&at.byte().to_le_bytes())?;
                    out.write_all(&[at.bit()])?;
                }
            }
        }
        Ok(())
    }

    /// Reads a witness [`Witness::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or name a node that cannot be.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut items = Vec::new();
        for _ in 0..count {
            let item = match reader.read::<u8>()? {
                Item::EMPTY => Item::Empty,
                Item::PRUNED => Item::Pruned(Digest::new(reader.read()?)),
                Item::LEAF => {
                    let key = reader.bytes()?.to_vec();
                    Item::Leaf(key, Digest::new(reader.read()?))
                }
                Item::FORK => {
                    let byte = reader.read::<u32>()?;
                    let bit = reader.read::<u8>()?;
                    Item::Fork(Position::new(byte, bit).ok_or(DecodeError::Invalid)?)
                }
                tag => return Err(DecodeError::Tag(tag)),
            };
            items.push(item);
        }
        Ok(Self { items })
    }
}

/// A branch at `at` over two checked subtrees: a subtree cut off must
/// lie clear of the range, as the key under its sibling shows.
fn branch<'w>(
    span: &Span<'_>,
    at: Position,
    left: &Checked<'w>,
    right: &Checked<'w>,
) -> Result<Checked<'w>, Invalid> {
    let known = left.known.or(right.known).ok_or(Invalid::Shape)?;
    let hidden = [(left, Side::Left), (right, Side::Right)]
        .into_iter()
        .any(|(child, hung)| {
            child.known.is_none() && !span.is_empty() && !span.clear_of(known, at, hung)
        });
    if hidden {
        return Err(Invalid::Hidden);
    }
    Ok(Checked {
        hash: fork(at, left.hash, right.hash),
        known: Some(known),
    })
}

/// A range of keys.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Span<'a> {
    start: Bound<&'a [u8]>,
    end: Bound<&'a [u8]>,
}

impl<'a> Span<'a> {
    pub(crate) const fn new((start, end): (Bound<&'a [u8]>, Bound<&'a [u8]>)) -> Self {
        Self { start, end }
    }

    /// Whether it holds no key for its bounds' sake: it ends before it
    /// starts, or where it starts and leaves either end out.
    pub(crate) fn is_empty(&self) -> bool {
        match (self.start, self.end) {
            (Bound::Included(start), Bound::Included(end)) => start > end,
            (Bound::Included(start) | Bound::Excluded(start), Bound::Excluded(end))
            | (Bound::Excluded(start), Bound::Included(end)) => start >= end,
            (Bound::Unbounded, _) | (_, Bound::Unbounded) => false,
        }
    }

    /// Whether `key` comes before the range.
    pub(crate) fn is_below(&self, key: &[u8]) -> bool {
        match self.start {
            Bound::Included(start) => key < start,
            Bound::Excluded(start) => key <= start,
            Bound::Unbounded => false,
        }
    }

    /// Whether `key` comes after the range.
    pub(crate) fn is_above(&self, key: &[u8]) -> bool {
        match self.end {
            Bound::Included(end) => key > end,
            Bound::Excluded(end) => key >= end,
            Bound::Unbounded => false,
        }
    }

    fn contains(&self, key: &[u8]) -> bool {
        !self.is_below(key) && !self.is_above(key)
    }

    /// Whether every key of a subtree hung on the `hung` side of a branch
    /// at `at`, over a key `known` on the other side, lies outside the
    /// range: the range ends before the subtree, or starts after it.
    fn clear_of(&self, known: &[u8], at: Position, hung: Side) -> bool {
        let ends_before = match self.end {
            Bound::Included(end) | Bound::Excluded(end) => {
                against(end, known, at, hung) == Ordering::Less
            }
            Bound::Unbounded => false,
        };
        let starts_after = match self.start {
            Bound::Included(start) | Bound::Excluded(start) => {
                against(start, known, at, hung) == Ordering::Greater
            }
            Bound::Unbounded => false,
        };
        ends_before || starts_after
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Invalid, Item, Witness};
    use crate::merkle::{Digest, Tree};

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0u8..3, 0..4)
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            key().prop_map(Bound::Included),
            key().prop_map(Bound::Excluded),
            Just(Bound::Unbounded),
        ]
    }

    fn as_slice(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        bound.as_ref().map(Vec::as_slice)
    }

    fn tree_of(keys: &[Vec<u8>]) -> (Tree, BTreeMap<Vec<u8>, Digest>) {
        let mut tree = Tree::new();
        let mut model = BTreeMap::new();
        for key in keys {
            let _replaced = tree.insert(key, Digest::of(key));
            let _old = model.insert(key.clone(), Digest::of(key));
        }
        (tree, model)
    }

    fn round_trip(witness: &Witness) -> Witness {
        let mut out = Vec::new();
        witness.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = Witness::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    }

    #[test]
    fn an_empty_tree_shows_nothing_anywhere() {
        let tree = Tree::new();
        let all = (Bound::Unbounded, Bound::Unbounded);
        let witness = tree.witness(all);
        assert_eq!(witness.verify(tree.root(), all), Ok(Vec::new()), "nothing");
        let (other, _) = tree_of(&[b"a".to_vec()]);
        assert_eq!(
            witness.verify(other.root(), all),
            Err(Invalid::Root),
            "another root"
        );
    }

    #[test]
    fn a_witness_for_one_key_cuts_off_the_rest() {
        let keys: Vec<Vec<u8>> = (0u8..64).map(|byte| vec![byte]).collect();
        let (tree, _) = tree_of(&keys);
        let key: &[u8] = &[17];
        let one = (Bound::Included(key), Bound::Included(key));
        let witness = tree.witness(one);
        assert!(witness.items.len() < 40, "small: {}", witness.items.len());
        assert_eq!(
            witness.verify(tree.root(), one),
            Ok(vec![(key, Digest::of(key))]),
            "the key"
        );
        let other: &[u8] = &[40];
        let elsewhere = (Bound::Included(other), Bound::Included(other));
        assert_eq!(
            witness.verify(tree.root(), elsewhere),
            Err(Invalid::Hidden),
            "not shown"
        );
        assert!(format!("{witness:?}").contains("nodes"), "debug");
    }

    #[test]
    fn a_malformed_witness_is_no_tree() {
        let root = Tree::new().root();
        let all = (Bound::Unbounded, Bound::Unbounded);
        let digest = Digest::of(b"x");
        let lone_fork = Witness::new(vec![Item::Fork(
            crate::merkle::bits::Position::new(0, 0).unwrap(),
        )]);
        assert_eq!(
            lone_fork.verify(root, all),
            Err(Invalid::Shape),
            "no children"
        );
        let two = Witness::new(vec![
            Item::Leaf(b"a".to_vec(), digest),
            Item::Leaf(b"b".to_vec(), digest),
        ]);
        assert_eq!(two.verify(root, all), Err(Invalid::Shape), "two trees");
        let none = Witness::new(Vec::new());
        assert_eq!(none.verify(root, all), Err(Invalid::Shape), "nothing");
        let inner = Witness::new(vec![Item::Leaf(b"a".to_vec(), digest), Item::Empty]);
        assert_eq!(inner.verify(root, all), Err(Invalid::Shape), "empty inside");
        let cut = Witness::new(vec![Item::Pruned(root)]);
        assert_eq!(cut.verify(root, all), Err(Invalid::Hidden), "all cut off");
        let mut bad = 1u32.to_le_bytes().to_vec();
        bad.push(9);
        assert!(
            Witness::decode(&mut Reader::new(&bad)).is_err(),
            "unknown tag"
        );
        let mut far = 1u32.to_le_bytes().to_vec();
        far.push(Item::FORK);
        far.extend_from_slice(&0u32.to_le_bytes());
        far.push(9);
        assert!(
            Witness::decode(&mut Reader::new(&far)).is_err(),
            "no ninth bit"
        );
        assert_eq!(
            Invalid::Hidden.to_string(),
            "the witness hides part of the range",
            "display"
        );
        assert_eq!(
            Invalid::Shape.to_string(),
            "the witness is not one tree",
            "display"
        );
        assert_eq!(
            Invalid::Root.to_string(),
            "the witness names another root",
            "display"
        );
    }

    proptest! {
        /// A witness for a range shows exactly the keys the tree holds
        /// there, and survives being written and read back.
        #[test]
        fn a_witness_shows_the_range(
            keys in proptest::collection::vec(key(), 0..24),
            start in bound(),
            end in bound(),
        ) {
            let (tree, model) = tree_of(&keys);
            let range = (as_slice(&start), as_slice(&end));
            let witness = round_trip(&tree.witness(range));
            let shown = witness.verify(tree.root(), range);
            let expected: Vec<(&[u8], Digest)> = if super::Span::new(range).is_empty() {
                Vec::new()
            } else {
                model.range::<[u8], _>(range).map(|(key, digest)| (key.as_slice(), *digest)).collect()
            };
            prop_assert_eq!(shown, Ok(expected));
        }

        /// Cutting off any leaf the range needs, or changing any digest,
        /// is caught.
        #[test]
        fn a_tampered_witness_is_caught(
            keys in proptest::collection::vec(key(), 1..24),
            start in bound(),
            end in bound(),
            pick in any::<proptest::sample::Index>(),
        ) {
            let (tree, _) = tree_of(&keys);
            let range = (as_slice(&start), as_slice(&end));
            let witness = tree.witness(range);
            let leaves: Vec<usize> = witness
                .items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| matches!(item, Item::Leaf(..)).then_some(index))
                .collect();
            if leaves.is_empty() || super::Span::new(range).is_empty() {
                return Ok(());
            }
            let index = leaves[pick.index(leaves.len())];
            let Item::Leaf(key, digest) = witness.items[index].clone() else {
                panic!("a leaf");
            };
            let mut changed = witness.clone();
            changed.items[index] = Item::Leaf(key.clone(), Digest::of(b"forged"));
            prop_assert_eq!(changed.verify(tree.root(), range), Err(Invalid::Root));
            let mut cut = witness;
            cut.items[index] = Item::Pruned(crate::merkle::leaf(&key, digest));
            let cut_shown = cut.verify(tree.root(), range);
            if super::Span::new(range).contains(&key) {
                prop_assert!(cut_shown.is_err(), "a key in the range was cut off");
            } else {
                prop_assert!(
                    cut_shown.as_ref().map_or(true, |shown| !shown.iter().any(|(held, _)| *held == key.as_slice())),
                    "a key outside the range is never shown"
                );
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Witness;

    /// Reading a witness never panics, whatever the bytes.
    #[kani::proof]
    #[kani::unwind(12)]
    fn decode_is_total() {
        let bytes: [u8; 10] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        let _read = Witness::decode(&mut Reader::new(&bytes[..len]));
    }
}
