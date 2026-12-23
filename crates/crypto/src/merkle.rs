//! An ordered Merkle tree over byte-string keys, and proofs of what a
//! range of its keys holds: what a Byzantine fault tolerant shard's
//! committee certifies its state by.
//!
//! A [`Tree`] maps keys to the [`Digest`]s of their contents and names
//! all of it by one [`Digest`], its root. It branches on the keys' bits
//! (a crit-bit tree, or binary Patricia trie), so the same keys and
//! digests make the same tree however they were inserted: replicas that
//! apply the same writes, or one that rebuilt its state from a snapshot,
//! agree on the root.
//!
//! A [`Witness`] is the tree with the parts no query needs cut off and
//! named by their hash. One who trusts a root checks a witness against it
//! and a range of keys, and learns every key the tree holds in that range
//! and its digest: a key missing from the answer is missing from the
//! tree. The witness reveals the keys just outside the range too, which is
//! how it shows that nothing in the range was cut off.
//!
//! ```
//! use std::ops::Bound;
//!
//! use oleaph_crypto::merkle::{Digest, Tree};
//!
//! let mut tree = Tree::new();
//! for key in [b"apple", b"grape", b"mango"] {
//!     let _old = tree.insert(key, Digest::of(key));
//! }
//! let range = (Bound::Included(&b"b"[..]), Bound::Excluded(&b"m"[..]));
//! let witness = tree.witness(range);
//! let found = witness.verify(tree.root(), range)?;
//! assert_eq!(found, [(&b"grape"[..], Digest::of(b"grape"))]);
//! # Ok::<(), oleaph_crypto::merkle::Invalid>(())
//! ```

mod arena;
mod bits;
mod bunch;
mod dense;
mod plot;
mod stand;
mod tree;
mod witness;

use std::fmt;
use std::io;
use std::sync::LazyLock;

pub use dense::{Branches, Dense};
pub use plot::Plot;
pub use stand::{Reach, Stand, between, parting};
pub use tree::{Batch, Sealed, Tree};
pub use witness::{Invalid, Witness};

/// Leaves of a tree, in the order of their keys: each with its key and the
/// digest of its content.
pub type Leaves = Vec<(Vec<u8>, Digest)>;

/// A 32-byte hash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// Wraps the 32 bytes of a hash.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The hash of `content`, as a leaf's digest.
    #[must_use]
    pub fn of(content: &[u8]) -> Self {
        let mut written = Content::new();
        let _hasher = written.0.update(content);
        written.digest()
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// A leaf's content as it is written, hashed and not kept: the digest is
/// [`Digest::of`] all that was written.
#[derive(Debug, Clone)]
pub struct Content(blake3::Hasher);

impl Content {
    /// Nothing written yet.
    #[must_use]
    pub fn new() -> Self {
        Self(hasher(&CONTENT_HASHER))
    }

    /// The digest of what was written.
    #[must_use]
    pub fn digest(&self) -> Digest {
        Digest(*self.0.finalize().as_bytes())
    }
}

impl Default for Content {
    fn default() -> Self {
        Self::new()
    }
}

impl io::Write for Content {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _hasher = self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .get(..4)
            .unwrap_or_default()
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// The context of [`Digest::of`].
const CONTENT: &str = "oleaph-crypto 2026-11 merkle content";
/// The context of a leaf's hash.
const LEAF: &str = "oleaph-crypto 2026-11 merkle leaf";
/// The context of a branch's hash.
const FORK: &str = "oleaph-crypto 2026-11 merkle fork";
/// The context of the empty tree's root.
const EMPTY: &str = "oleaph-crypto 2026-11 merkle empty";

/// A hasher in the context of each: deriving a context's key costs a
/// compression, more than hashing a leaf's own bytes, so each is
/// derived once and the hasher copied after.
static CONTENT_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(CONTENT));
static LEAF_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(LEAF));
/// The key derived from [`FORK`], which [`fork`] starts from.
static FORK_KEY: LazyLock<blake3::hazmat::ContextKey> =
    LazyLock::new(|| blake3::hazmat::hash_derive_key_context(FORK));

/// How many bytes of input one BLAKE3 chunk counter step stands for.
const CHUNK: u64 = 1024;

/// A fresh hasher in the context `derived` holds.
fn hasher(derived: &LazyLock<blake3::Hasher>) -> blake3::Hasher {
    blake3::Hasher::clone(derived)
}

/// The root of a tree that holds nothing.
fn empty() -> Digest {
    Digest(*blake3::Hasher::new_derive_key(EMPTY).finalize().as_bytes())
}

/// The hash of a leaf: its key and its digest.
fn leaf(key: &[u8], digest: Digest) -> Digest {
    let mut hasher = hasher(&LEAF_HASHER);
    let _hasher = hasher
        .update(&u64::try_from(key.len()).unwrap_or(u64::MAX).to_le_bytes())
        .update(key)
        .update(&digest.0);
    Digest(*hasher.finalize().as_bytes())
}

/// The hash of a branch at `at` between `left` and `right`: one BLAKE3
/// compression. The two hashes fill one 64-byte block, and the branch's
/// position goes in the block's chunk counter, as BLAKE3 numbers the
/// chunks of a long input: the chaining value of the chunk `left ‖ right`
/// would be at that place, in the key derived from [`FORK`].
///
/// Branches at different places differ in the counter, and branches at
/// the same place in the block, so telling two of them apart is finding a
/// collision in the compression function. The flags and key keep it apart
/// from every other hash here: a leaf, content and the empty root are
/// root outputs in keys derived from other contexts.
fn fork(at: bits::Position, left: Digest, right: Digest) -> Digest {
    use blake3::hazmat::HasherExt as _;
    // Each byte's group has nine bits, so at most 2^32 * 9 places, each a
    // chunk of 1024 bytes: under 2^46.
    let place = u64::from(at.byte())
        .saturating_mul(9)
        .saturating_add(u64::from(at.bit()))
        .saturating_mul(CHUNK);
    let mut block = [0; 64];
    let (low, high) = block.split_at_mut(32);
    low.copy_from_slice(&left.0);
    high.copy_from_slice(&right.0);
    let mut hasher = blake3::Hasher::new_from_context_key(&FORK_KEY);
    let _hasher = hasher.set_input_offset(place).update(&block);
    Digest(hasher.finalize_non_root())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::{CONTENT, Content, Digest, FORK, LEAF, bits, fork, leaf};

    /// The hash of `parts` in the key derived from `context`, as BLAKE3
    /// defines it.
    fn derived(context: &str, parts: &[&[u8]]) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new_derive_key(context);
        for part in parts {
            let _hasher = hasher.update(part);
        }
        *hasher.finalize().as_bytes()
    }

    #[test]
    fn content_written_in_parts_has_the_digest_of_the_whole() {
        let mut content = Content::new();
        content.write_all(b"con").unwrap();
        content.write_all(b"tent").unwrap();
        content.flush().unwrap();
        assert_eq!(content.digest(), Digest::of(b"content"));
        assert_eq!(Content::default().digest(), Digest::of(b""));
    }

    #[test]
    fn each_hash_is_in_the_key_derived_from_its_context() {
        let content = Digest::of(b"content");
        assert_eq!(
            content.as_bytes(),
            &derived(CONTENT, &[b"content"]),
            "content"
        );
        let key = b"key";
        assert_eq!(
            leaf(key, content).as_bytes(),
            &derived(LEAF, &[&3_u64.to_le_bytes(), key, content.as_bytes()]),
            "leaf"
        );
    }

    #[test]
    fn a_branch_hashes_as_the_chunk_at_its_place_in_a_long_input() {
        let at = bits::split(b"\x00", b"\x10").unwrap();
        let place = usize::try_from(at.byte() * 9 + u32::from(at.bit())).unwrap();
        assert!(place.is_power_of_two(), "the left subtree is whole");
        let (left, right) = (Digest::new([3; 32]), Digest::new([7; 32]));
        // An input of `place` chunks of filler, then the two hashes as the
        // last chunk: its BLAKE3 tree is the filler's subtree on the left
        // and the branch's chunk on the right.
        let filler = vec![0x5a; place * 1024];
        let mut input = filler.clone();
        input.extend_from_slice(left.as_bytes());
        input.extend_from_slice(right.as_bytes());
        let whole = derived(FORK, &[&input]);
        let key = blake3::hazmat::hash_derive_key_context(FORK);
        let mut hasher = <blake3::Hasher as blake3::hazmat::HasherExt>::new_from_context_key(&key);
        let padding = blake3::hazmat::HasherExt::finalize_non_root(hasher.update(&filler));
        let merged = blake3::hazmat::merge_subtrees_root(
            &padding,
            fork(at, left, right).as_bytes(),
            blake3::hazmat::Mode::DeriveKeyMaterial(&key),
        );
        assert_eq!(merged.as_bytes(), &whole, "BLAKE3's own tree");
        assert_ne!(
            fork(at, left, right),
            fork(at, right, left),
            "the sides count"
        );
        let other = bits::split(b"\x00", b"\x08").unwrap();
        assert_ne!(
            fork(at, left, right),
            fork(other, left, right),
            "the place counts"
        );
        // The last bit of a byte's group, and the first of the next.
        let last = bits::split(b"\x00", b"\x01").unwrap();
        let next = bits::split(b"\x00", b"\x00\x00").unwrap();
        assert_ne!(
            fork(last, left, right),
            fork(next, left, right),
            "groups apart"
        );
    }

    #[test]
    fn a_digest_shows_its_first_bytes() {
        let digest = Digest::new([0xab; 32]);
        assert_eq!(format!("{digest:?}"), "abababab", "four bytes in hex");
        assert_eq!(digest.as_bytes(), &[0xab; 32], "the bytes");
    }
}
