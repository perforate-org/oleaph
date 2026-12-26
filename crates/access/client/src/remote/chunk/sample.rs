//! A sample of a part of a chunk, which shows that whoever gives it has the
//! part, to one that knows no more of it than its hash and its length.
//!
//! BLAKE3 hashes its input as the leaves of a tree, 1 KiB each, whose root is
//! the hash. So a leaf, with the hash of the subtree beside each step on the
//! way to it, can be checked against the hash alone, and nothing has to be
//! prepared for it when the part is put, nor kept. To make these hashes the
//! whole part is read, as the one who made them reads it to check it first.
//!
//! ```text
//! leaf  = at u32
//! proof = bytes(leaf) count u8 hash[32]*
//! ```
//!
//! The hashes are in the order of the steps, from the root on.

use std::fmt;
use std::io;
use std::ops::Range;

use blake3::hazmat::{
    ChainingValue, HasherExt as _, Mode, left_subtree_len, merge_subtrees_non_root,
    merge_subtrees_root,
};
use oleaph_codec::{DecodeError, Reader, put_bytes};

/// How many bytes a leaf has, but the last, which may have fewer.
const LEAF: usize = blake3::CHUNK_LEN;

/// Which leaf of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leaf(u32);

impl Leaf {
    /// Writes it as the module says.
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Leaf::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

/// On which side of a step on the way to a leaf the subtree beside it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// The way from the root of the tree of some bytes to a leaf of it.
struct Way {
    /// The bytes of the leaf.
    leaf: Range<usize>,
    /// The side and the bytes of the subtree beside each step, from the root.
    beside: Vec<(Side, Range<usize>)>,
}

impl Way {
    /// The way to `leaf` of `len` bytes, if they have that many leaves.
    fn to(leaf: Leaf, len: usize) -> Option<Self> {
        let at = usize::try_from(leaf.0).ok()?.checked_mul(LEAF)?;
        let mut under = 0..len;
        let mut beside = Vec::new();
        while under.len() > LEAF {
            let step = left_subtree_len(u64::try_from(under.len()).ok()?);
            let middle = under.start.checked_add(usize::try_from(step).ok()?)?;
            let (left, right) = (under.start..middle, middle..under.end);
            under = if at < middle {
                beside.push((Side::Right, right));
                left
            } else {
                beside.push((Side::Left, left));
                right
            };
        }
        under.contains(&at).then_some(Self {
            leaf: under,
            beside,
        })
    }
}

/// The hash of the subtree over `bytes`, which start `at` bytes into the
/// input, and are not all of it.
fn subtree(bytes: &[u8], at: usize) -> Option<ChainingValue> {
    let at = u64::try_from(at).ok()?;
    let mut hasher = blake3::Hasher::new();
    let _hasher = hasher.set_input_offset(at).update(bytes);
    Some(hasher.finalize_non_root())
}

/// A leaf of a part, and what it takes to check it.
#[derive(Clone, PartialEq, Eq)]
pub struct Proof {
    leaf: Vec<u8>,
    /// The hash of the subtree beside each step on the way to the leaf.
    beside: Vec<ChainingValue>,
}

impl Proof {
    /// The proof of `leaf` of `bytes`, if there is one.
    pub(super) fn of(leaf: Leaf, bytes: &[u8]) -> Option<Self> {
        let way = Way::to(leaf, bytes.len())?;
        let beside = way.beside.into_iter().map(|(_, under)| {
            let at = under.start;
            subtree(bytes.get(under)?, at)
        });
        Some(Self {
            beside: beside.collect::<Option<_>>()?,
            leaf: bytes.get(way.leaf)?.to_vec(),
        })
    }

    /// Writes it as the module says.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, &self.leaf)?;
        out.push(u8::try_from(self.beside.len()).map_err(io::Error::other)?);
        for hash in &self.beside {
            out.extend_from_slice(hash);
        }
        Ok(())
    }

    /// Reads what [`Proof::encode`] wrote.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let leaf = reader.bytes()?.to_vec();
        let steps: u8 = reader.read()?;
        let beside = (0..steps).map(|_| reader.read());
        Ok(Self {
            leaf,
            beside: beside.collect::<Result<_, _>>()?,
        })
    }
}

impl fmt::Debug for Proof {
    /// How much there is of it, not its bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proof")
            .field("leaf", &self.leaf.len())
            .field("beside", &self.beside.len())
            .finish()
    }
}

/// What is known of a part by one that does not have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Root {
    hash: blake3::Hash,
    len: usize,
}

impl Root {
    /// The part of `len` bytes that hash to `hash`.
    pub(super) const fn new(hash: [u8; 32], len: usize) -> Self {
        Self {
            hash: blake3::Hash::from_bytes(hash),
            len,
        }
    }

    /// The leaf that `draw`, which is any number as likely as another, picks.
    pub(super) fn pick(self, draw: u64) -> Leaf {
        let leaves = u64::try_from(self.len.div_ceil(LEAF)).unwrap_or(u64::MAX);
        let picked = draw.checked_rem(leaves).unwrap_or_default();
        Leaf(u32::try_from(picked).unwrap_or_default())
    }

    /// Whether `proof` shows that whoever made it has `leaf` of the part.
    pub(super) fn is_shown_by(self, leaf: Leaf, proof: &Proof) -> bool {
        self.climbed(leaf, proof) == Some(self.hash)
    }

    /// The hash of the part, if `proof` is of `leaf` of it.
    fn climbed(self, leaf: Leaf, proof: &Proof) -> Option<blake3::Hash> {
        let way = Way::to(leaf, self.len)?;
        if proof.leaf.len() != way.leaf.len() || proof.beside.len() != way.beside.len() {
            return None;
        }
        let sides = way.beside.into_iter().map(|(side, _)| side);
        let mut steps = sides.zip(&proof.beside);
        let Some(first) = steps.next() else {
            return Some(blake3::hash(&proof.leaf));
        };
        let under = subtree(&proof.leaf, way.leaf.start)?;
        let under = steps.rev().fold(under, |under, step| {
            let (left, right) = ordered(step, &under);
            merge_subtrees_non_root(left, right, Mode::Hash)
        });
        let (left, right) = ordered(first, &under);
        Some(merge_subtrees_root(left, right, Mode::Hash))
    }
}

/// The hash beside a step and that `under` it, the left one first.
const fn ordered<'h>(
    (side, beside): (Side, &'h ChainingValue),
    under: &'h ChainingValue,
) -> (&'h ChainingValue, &'h ChainingValue) {
    match side {
        Side::Left => (beside, under),
        Side::Right => (under, beside),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{LEAF, Leaf, Proof, Root};

    /// `len` bytes, no two leaves of which are the same.
    fn bytes(len: usize) -> Vec<u8> {
        let words = (0_u32..).flat_map(u32::to_le_bytes);
        words.take(len).collect()
    }

    fn root(bytes: &[u8]) -> Root {
        Root::new(*blake3::hash(bytes).as_bytes(), bytes.len())
    }

    fn leaves(len: usize) -> impl Iterator<Item = Leaf> {
        (0..u32::try_from(len.div_ceil(LEAF)).unwrap()).map(Leaf)
    }

    #[test]
    fn every_leaf_shows_that_there_is_the_part() {
        for len in [
            1,
            1023,
            1024,
            1025,
            2048,
            2049,
            3 * 1024,
            7 * 1024 + 1,
            16 * 1024,
        ] {
            let bytes = bytes(len);
            for leaf in leaves(len) {
                let proof = Proof::of(leaf, &bytes).unwrap();
                let shown = |of: &Leaf| root(&bytes).is_shown_by(*of, &proof);
                let shown: Vec<Leaf> = leaves(len).filter(shown).collect();
                assert_eq!(shown, [leaf], "of {len}");
            }
            let past = Leaf(u32::try_from(len.div_ceil(LEAF)).unwrap());
            assert_eq!(Proof::of(past, &bytes), None, "past {len}");
            let last = Proof::of(Leaf(0), &bytes).unwrap();
            assert!(!root(&bytes).is_shown_by(past, &last), "past {len}");
        }
        assert_eq!(Proof::of(Leaf(0), &[]), None, "there is none");
    }

    #[test]
    fn the_largest_part_takes_ten_hashes() {
        let bytes = bytes(1 << 20);
        let proof = Proof::of(Leaf(1023), &bytes).unwrap();
        assert_eq!(format!("{proof:?}"), "Proof { leaf: 1024, beside: 10 }");
        assert!(root(&bytes).is_shown_by(Leaf(1023), &proof));
    }

    #[test]
    fn a_proof_is_of_one_length() {
        let bytes = bytes(5 * LEAF);
        let proof = Proof::of(Leaf(1), &bytes).unwrap();
        let hash = *blake3::hash(&bytes).as_bytes();
        for len in [0, LEAF, 4 * LEAF, 4 * LEAF + 1, 6 * LEAF, 9 * LEAF] {
            let is_shown = Root::new(hash, len).is_shown_by(Leaf(1), &proof);
            // The way to the leaf is the same in every tree of 5 to 8 leaves.
            let is_alike = len > 4 * LEAF && len <= 8 * LEAF;
            assert_eq!(is_shown, is_alike, "{len}");
        }
    }

    #[test]
    fn a_proof_has_no_more_and_no_fewer_hashes_than_steps() {
        let bytes = bytes(5 * LEAF);
        let proof = Proof::of(Leaf(1), &bytes).unwrap();
        let mut more = proof.clone();
        more.beside.push([0; 32]);
        let mut fewer = proof;
        let _last = fewer.beside.pop();
        for other in [more, fewer] {
            assert!(!root(&bytes).is_shown_by(Leaf(1), &other), "{other:?}");
        }
    }

    #[test]
    fn any_leaf_is_picked() {
        let part = root(&bytes(3 * LEAF + 1));
        let picked: Vec<Leaf> = (0..5).map(|draw| part.pick(draw)).collect();
        assert_eq!(picked, [0, 1, 2, 3, 0].map(Leaf));
        assert_eq!(Root::new([0; 32], 0).pick(7), Leaf(0), "of nothing");
    }

    proptest! {
        #[test]
        fn a_proof_reads_as_it_is_written_and_no_other_shows_the_part(
            len in 1_usize..20_000,
            draw in any::<u64>(),
            at in any::<prop::sample::Index>(),
            bit in 0_u8..8,
        ) {
            let bytes = bytes(len);
            let part = root(&bytes);
            let leaf = part.pick(draw);
            let proof = Proof::of(leaf, &bytes).unwrap();
            let mut out = Vec::new();
            proof.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Proof::decode(&mut reader), Ok(proof.clone()));
            reader.finish().unwrap();
            prop_assert!(part.is_shown_by(leaf, &proof));
            // One bit of it is another.
            let at = at.index(out.len());
            out[at] ^= 1 << bit;
            if let Ok(other) = Proof::decode(&mut Reader::new(&out)) {
                prop_assert!(!part.is_shown_by(leaf, &other));
            }
        }
    }
}
