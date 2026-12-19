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

mod bits;
mod tree;
mod witness;

use std::fmt;
use std::sync::LazyLock;

pub use tree::{Batch, Sealed, Tree};
pub use witness::{Invalid, Witness};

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
        Self(
            *hasher(&CONTENT_HASHER)
                .update(content)
                .finalize()
                .as_bytes(),
        )
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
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
/// compression, more than hashing a branch's own bytes, so each is
/// derived once and the hasher copied after.
static CONTENT_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(CONTENT));
static LEAF_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(LEAF));
static FORK_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(FORK));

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

/// The hash of a branch at `at` between `left` and `right`.
fn fork(at: bits::Position, left: Digest, right: Digest) -> Digest {
    let mut hasher = hasher(&FORK_HASHER);
    let _hasher = hasher
        .update(&at.byte().to_le_bytes())
        .update(&[at.bit()])
        .update(&left.0)
        .update(&right.0);
    Digest(*hasher.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::{CONTENT, Digest, FORK, LEAF, bits, fork, leaf};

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
        let at = bits::split(b"a", b"b").unwrap();
        let right = Digest::new([7; 32]);
        assert_eq!(
            fork(at, content, right).as_bytes(),
            &derived(
                FORK,
                &[
                    &at.byte().to_le_bytes(),
                    &[at.bit()],
                    content.as_bytes(),
                    right.as_bytes()
                ]
            ),
            "fork"
        );
    }

    #[test]
    fn a_digest_shows_its_first_bytes() {
        let digest = Digest::new([0xab; 32]);
        assert_eq!(format!("{digest:?}"), "abababab", "four bytes in hex");
        assert_eq!(digest.as_bytes(), &[0xab; 32], "the bytes");
    }
}
