//! The hashes a tree is made of, and what each one hashes.
//!
//! Verus takes BLAKE3 as a function of its input it knows nothing of
//! ([`blake3`]), and proves the rest: that the input written for a leaf or
//! a branch tells every key, digest and place apart. So two nodes with one
//! hash are a collision in BLAKE3, not in how this module spells them.

use std::fmt;
use std::io;
use std::sync::LazyLock;

#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::merkle::bits::Position;

verus! {

/// What BLAKE3 is given for a node of a tree, in proofs. Each kind is
/// hashed in the key derived from its own context.
#[cfg(verus_keep_ghost)]
pub(crate) ghost enum Input {
    /// The empty tree.
    Empty,
    /// A leaf's bytes.
    Leaf(Seq<u8>),
    /// A branch's place, the block's chunk counter in bytes, and the block.
    Fork(u64, Seq<u8>),
}

/// BLAKE3, in proofs: a function of which nothing is known.
pub(crate) uninterp spec fn blake3(input: Input) -> [u8; 32];

/// The bytes a leaf hashes: the key's length, the key and its digest.
pub(crate) open spec fn leaf_input(key: Seq<u8>, digest: Seq<u8>) -> Seq<u8> {
    vstd::bytes::spec_u64_to_le_bytes(key.len() as u64) + key + digest
}

/// The chunk counter of a branch at bit `bit` of the group of byte `byte`.
pub(crate) open spec fn place_of(byte: int, bit: int) -> int {
    (byte * 9 + bit) * 1024
}

/// A 32-byte hash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[verifier::external_derive]
pub struct Digest([u8; 32]);

impl Digest {
    /// Its bytes, in proofs.
    pub closed spec fn view(self) -> Seq<u8> {
        self.0@
    }

    /// Wraps the 32 bytes of a hash.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> (digest: Self)
        ensures
            digest@ == bytes@,
    {
        Self(bytes)
    }

    /// The hash of `content`, as a leaf's digest.
    #[must_use]
    #[verifier::external]
    pub fn of(content: &[u8]) -> Self {
        let mut written = Content::new();
        let _hasher = written.0.update(content);
        written.digest()
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> (bytes: &[u8; 32])
        ensures
            bytes@ == self@,
    {
        &self.0
    }

    /// Whether it is `other`. Trusted: Verus has no specification of the
    /// comparison of arrays.
    #[verifier::external_body]
    pub(crate) fn is(self, other: Self) -> (same: bool)
        ensures
            same == (self@ == other@),
            same == (self == other),
    {
        self == other
    }
}

/// The root of a tree that holds nothing.
#[verifier::external_body]
pub(super) fn empty() -> (hash: Digest)
    ensures
        hash@ == blake3(Input::Empty)@,
{
    Digest(*blake3::Hasher::new_derive_key(EMPTY).finalize().as_bytes())
}

/// The hash of a leaf: its key and its digest. Trusted: it is where the
/// bytes meet the hasher.
#[verifier::external_body]
pub(super) fn leaf(key: &[u8], digest: Digest) -> (hash: Digest)
    ensures
        hash@ == blake3(Input::Leaf(leaf_input(key@, digest@)))@,
{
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
#[expect(
    clippy::arithmetic_side_effects,
    reason = "Verus proves the place below 2^46: each byte's group has nine bits, each a chunk"
)]
pub(super) fn fork(at: Position, left: Digest, right: Digest) -> (hash: Digest)
    ensures
        hash@ == blake3(Input::Fork(place_of(at.group(), at.place()) as u64, left@ + right@))@,
        0 <= at.group() <= u32::MAX,
        0 <= at.place() <= 8,
{
    let place = (u64::from(at.byte()) * 9 + u64::from(at.bit())) * CHUNK;
    fork_of(place, left, right)
}

/// How many bytes of input one BLAKE3 chunk counter step stands for.
const CHUNK: u64 = 1024;

/// BLAKE3's chaining value of the block `left ‖ right` at `place`.
/// Trusted, as [`leaf`] is.
#[verifier::external_body]
fn fork_of(place: u64, left: Digest, right: Digest) -> (hash: Digest)
    ensures
        hash@ == blake3(Input::Fork(place, left@ + right@))@,
{
    use blake3::hazmat::HasherExt as _;
    let mut block = [0; 64];
    let (low, high) = block.split_at_mut(32);
    low.copy_from_slice(&left.0);
    high.copy_from_slice(&right.0);
    let mut hasher = blake3::Hasher::new_from_context_key(&FORK_KEY);
    let _hasher = hasher.set_input_offset(place).update(&block);
    Digest(hasher.finalize_non_root())
}

/// A digest is 32 bytes.
pub(crate) proof fn digests_have_32_bytes(digest: Digest)
    ensures
        digest@.len() == 32,
{
}

/// A leaf's bytes tell its key and its digest.
pub(crate) proof fn leaf_inputs_differ(a: (Seq<u8>, Seq<u8>), b: (Seq<u8>, Seq<u8>))
    requires
        a.1.len() == 32,
        b.1.len() == 32,
        leaf_input(a.0, a.1) == leaf_input(b.0, b.1),
    ensures
        a == b,
{
    let (one, other) = (leaf_input(a.0, a.1), leaf_input(b.0, b.1));
    vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
    assert(one.len() == 8 + a.0.len() + 32);
    assert(other.len() == 8 + b.0.len() + 32);
    assert(a.0 =~= one.subrange(8, (8 + a.0.len()) as int));
    assert(b.0 =~= other.subrange(8, (8 + b.0.len()) as int));
    assert(a.1 =~= one.subrange((8 + a.0.len()) as int, one.len() as int));
    assert(b.1 =~= other.subrange((8 + b.0.len()) as int, other.len() as int));
}

/// A branch's place and block tell its position and both hashes.
pub(crate) proof fn fork_inputs_differ(a: (int, int), b: (int, int))
    requires
        0 <= a.1 <= 8,
        0 <= b.1 <= 8,
        place_of(a.0, a.1) == place_of(b.0, b.1),
    ensures
        a == b,
{
}

} // verus!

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

/// A fresh hasher in the context `derived` holds.
fn hasher(derived: &LazyLock<blake3::Hasher>) -> blake3::Hasher {
    blake3::Hasher::clone(derived)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::{CONTENT, Content, Digest, FORK, LEAF, fork, leaf};
    use crate::merkle::bits;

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
