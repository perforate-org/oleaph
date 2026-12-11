//! Leighton–Micali signatures (LMS, RFC 8554) with SHA-256/192, the
//! parameter sets of NIST SP 800-208: `LMS_SHA256_M24_H*` over
//! `LMOTS_SHA256_N24_W4`.
//!
//! An LMS key is a Merkle tree of one-time keys: its public key is the
//! tree's root, and each signature is one leaf's one-time signature with
//! the path from that leaf to the root. Its security rests on SHA-256
//! alone, as SLH-DSA's does, but a signature is about a tenth of
//! SLH-DSA-SHA2-128f's and a twelfth as slow to make, because the signer
//! keeps state: **a leaf signs one message, ever**. A second message under
//! the same leaf lets anyone forge others under that leaf.
//!
//! So these keys stay out of [`SigningKey`](crate::SigningKey), whose
//! callers sign as often as they like. Here the caller names the leaf
//! each signature uses, and a [`Public`] key checks that a signature used
//! the leaf its verifier expects. A caller that derives the leaf from
//! something it may say only once, such as a consensus replica's vote in
//! a view, turns a reused leaf into what it already is: that replica
//! saying two things in that view. Forgeries stay inside the leaf, so
//! inside that view.
//!
//! Every signature is deterministic: the randomizer `C` is derived from
//! the secret seed and the leaf, as the reference implementation's
//! `SEED_RANDOMIZER_INDEX` derives it.
//!
//! A [`Secret`] keeps the upper levels of its tree and computes the
//! lower [`BOTTOM`] levels of a leaf's subtree when it first signs in it,
//! about 5 ms on one core; [`Secret::prepare`] computes one ahead of
//! time.

use std::fmt;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

/// The bytes in a hash: SHA-256 truncated to 192 bits.
const N: usize = 24;

/// One hash: a chain's value, a leaf or a node of the tree.
type Node = [u8; N];

/// The number of Winternitz chains, `p`, for `n = 24` and `w = 4`.
const P: usize = 51;

/// The last value of a chain, `2^w - 1`.
const CHAIN_END: u8 = 15;

/// The bytes in a key pair's identifier, `I`.
const ID_LEN: usize = 16;

/// `LMOTS_SHA256_N24_W4`.
const OTS_TYPE: u32 = 7;

/// The levels below a subtree's root that a [`Secret`] computes when it
/// signs, rather than keeping: 64 leaves.
pub const BOTTOM: u32 = 6;

/// The length of a one-time signature: its type, `C`, and a value per
/// chain.
const OTS_LEN: usize = 4 + N + P * N;

/// The length of an encoded public key: the LMS type, the LM-OTS type,
/// `I` and the root.
pub const PUBLIC_LEN: usize = 4 + 4 + ID_LEN + N;

/// Domain separators of RFC 8554.
const D_PBLC: [u8; 2] = [0x80, 0x80];
const D_MESG: [u8; 2] = [0x81, 0x81];
const D_LEAF: [u8; 2] = [0x82, 0x82];
const D_INTR: [u8; 2] = [0x83, 0x83];

/// The chain index the randomizer `C` is derived under: no chain has it.
const RANDOMIZER: [u8; 2] = [0xff, 0xfd];

/// The key derivation context that expands a seed into `I` and `SEED`.
const EXPAND: &str = "oleaph 2026-12 lms-sha256-n24-w4 key";

/// How many leaves a key has: `2^h`, and so how many messages it signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Height {
    /// 32 leaves.
    H5,
    /// 1,024 leaves.
    H10,
    /// 32,768 leaves.
    H15,
    /// 1,048,576 leaves.
    H20,
    /// 33,554,432 leaves.
    H25,
}

impl Height {
    /// Every height, lowest first.
    pub const ALL: [Self; 5] = [Self::H5, Self::H10, Self::H15, Self::H20, Self::H25];

    /// `h`.
    #[must_use]
    pub const fn levels(self) -> u32 {
        match self {
            Self::H5 => 5,
            Self::H10 => 10,
            Self::H15 => 15,
            Self::H20 => 20,
            Self::H25 => 25,
        }
    }

    /// The number of leaves, `2^h`.
    #[must_use]
    pub const fn leaves(self) -> u32 {
        match self {
            Self::H5 => 1 << 5,
            Self::H10 => 1 << 10,
            Self::H15 => 1 << 15,
            Self::H20 => 1 << 20,
            Self::H25 => 1 << 25,
        }
    }

    /// The length of a signature: `q`, the one-time signature, the LMS
    /// type and a node per level.
    #[must_use]
    pub const fn signature_len(self) -> usize {
        match self {
            Self::H5 => 4 + OTS_LEN + 4 + 5 * N,
            Self::H10 => 4 + OTS_LEN + 4 + 10 * N,
            Self::H15 => 4 + OTS_LEN + 4 + 15 * N,
            Self::H20 => 4 + OTS_LEN + 4 + 20 * N,
            Self::H25 => 4 + OTS_LEN + 4 + 25 * N,
        }
    }

    /// The `LMS_SHA256_M24_H*` type code of SP 800-208.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::H5 => 0x0a,
            Self::H10 => 0x0b,
            Self::H15 => 0x0c,
            Self::H20 => 0x0d,
            Self::H25 => 0x0e,
        }
    }

    /// The height whose type code is `code`, if any is.
    #[must_use]
    pub fn of_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|height| height.code() == code)
    }

    /// The levels a subtree spans below its root: [`BOTTOM`], or the
    /// whole tree when it is shorter.
    const fn bottom(self) -> u32 {
        match self {
            Self::H5 => 5,
            Self::H10 | Self::H15 | Self::H20 | Self::H25 => BOTTOM,
        }
    }
}

/// Which of a key's leaves a signature uses, `q`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Leaf(u32);

impl Leaf {
    /// Leaf `index`, counted from 0.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// Its index.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// The parts of a key that name every hash: `I`, and the height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Frame {
    height: Height,
    id: [u8; ID_LEN],
}

impl Frame {
    fn sha(&self, parts: &[&[u8]]) -> Node {
        let mut hasher = Sha256::new();
        hasher.update(self.id);
        for part in parts {
            hasher.update(part);
        }
        let mut node = [0; N];
        node.iter_mut()
            .zip(hasher.finalize().iter())
            .for_each(|(to, from)| *to = *from);
        node
    }

    /// Hashes `value` along chain `chain` of leaf `q`, through `steps`.
    fn chain(&self, q: u32, chain: u16, steps: Range<u8>, value: Node) -> Node {
        steps.fold(value, |value, step| {
            self.sha(&[&q.to_be_bytes(), &chain.to_be_bytes(), &[step], &value])
        })
    }

    /// The tree's node number of leaf `q`: `2^h + q`, or `None` past the
    /// last leaf.
    fn leaf_node(&self, q: u32) -> Option<u32> {
        (q < self.height.leaves()).then(|| self.height.leaves().checked_add(q))?
    }

    /// The hash of node `r` over its children.
    fn parent(&self, r: u32, left: &Node, right: &Node) -> Node {
        self.sha(&[&r.to_be_bytes(), &D_INTR, left, right])
    }

    /// The node a one-time public key `k` makes at leaf `q`.
    fn leaf(&self, q: u32, k: &Node) -> Option<Node> {
        let r = self.leaf_node(q)?;
        Some(self.sha(&[&r.to_be_bytes(), &D_LEAF, k]))
    }

    /// The digits a one-time signature over `digest` reveals: `digest`'s
    /// nibbles, then its checksum's.
    fn digits(digest: &Node) -> impl Iterator<Item = u8> {
        let nibbles = |bytes: &[u8]| -> Vec<u8> {
            bytes
                .iter()
                .flat_map(|byte| [byte.wrapping_shr(4), byte & 0x0f])
                .collect()
        };
        let checksum = nibbles(digest)
            .iter()
            .fold(0_u16, |sum, digit| {
                sum.saturating_add(u16::from(CHAIN_END.saturating_sub(*digit)))
            })
            .wrapping_shl(4);
        let mut all = nibbles(digest);
        all.extend(nibbles(&checksum.to_be_bytes()));
        all.into_iter().take(P)
    }

    /// The randomized digest of `message` at leaf `q`: `Q`.
    fn digest(&self, q: u32, randomizer: &Node, message: &[u8]) -> Node {
        self.sha(&[&q.to_be_bytes(), &D_MESG, randomizer, message])
    }
}

/// An LMS public key: a tree's root.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Public {
    frame: Frame,
    root: Node,
}

impl Public {
    /// How many leaves the key has.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.frame.height
    }

    /// The key as RFC 8554 encodes it: the LMS type, the LM-OTS type, `I`
    /// and the root.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; PUBLIC_LEN] {
        let mut bytes = [0; PUBLIC_LEN];
        bytes
            .iter_mut()
            .zip(
                self.frame
                    .height
                    .code()
                    .to_be_bytes()
                    .iter()
                    .chain(&OTS_TYPE.to_be_bytes())
                    .chain(&self.frame.id)
                    .chain(&self.root),
            )
            .for_each(|(to, from)| *to = *from);
        bytes
    }

    /// The key `bytes` encode, if they are one of these parameter sets'.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (lms, rest) = bytes.split_first_chunk::<4>()?;
        let (ots, rest) = rest.split_first_chunk::<4>()?;
        let (id, rest) = rest.split_first_chunk::<ID_LEN>()?;
        let root = <[u8; N]>::try_from(rest).ok()?;
        if u32::from_be_bytes(*ots) != OTS_TYPE {
            return None;
        }
        let height = Height::of_code(u32::from_be_bytes(*lms))?;
        Some(Self {
            frame: Frame { height, id: *id },
            root,
        })
    }

    /// Whether `signature` is this key's over `message`, made with leaf
    /// `leaf`.
    #[must_use]
    pub fn verify(&self, leaf: Leaf, message: &[u8], signature: &[u8]) -> bool {
        self.root_of(leaf, message, signature)
            .is_some_and(|root| root == self.root)
    }

    /// The root `signature` leads to, if it is well formed and uses
    /// `leaf`.
    fn root_of(&self, leaf: Leaf, message: &[u8], signature: &[u8]) -> Option<Node> {
        let frame = &self.frame;
        if signature.len() != frame.height.signature_len() {
            return None;
        }
        let (q, rest) = signature.split_first_chunk::<4>()?;
        let (ots, rest) = rest.split_first_chunk::<4>()?;
        let (randomizer, rest) = rest.split_first_chunk::<N>()?;
        let (values, rest) = rest.split_at_checked(P.checked_mul(N)?)?;
        let (lms, path) = rest.split_first_chunk::<4>()?;
        let q = u32::from_be_bytes(*q);
        if q != leaf.0
            || u32::from_be_bytes(*ots) != OTS_TYPE
            || u32::from_be_bytes(*lms) != frame.height.code()
        {
            return None;
        }
        let digest = frame.digest(q, randomizer, message);
        let mut hasher = Sha256::new();
        hasher.update(frame.id);
        hasher.update(q.to_be_bytes());
        hasher.update(D_PBLC);
        for ((chain, digit), value) in (0_u16..)
            .zip(Frame::digits(&digest))
            .zip(values.chunks_exact(N))
        {
            let value = <[u8; N]>::try_from(value).ok()?;
            hasher.update(frame.chain(q, chain, digit..CHAIN_END, value));
        }
        let mut k = [0; N];
        k.iter_mut()
            .zip(hasher.finalize().iter())
            .for_each(|(to, from)| *to = *from);
        let mut r = frame.leaf_node(q)?;
        let mut node = frame.leaf(q, &k)?;
        for sibling in path.chunks_exact(N) {
            let sibling = <[u8; N]>::try_from(sibling).ok()?;
            let parent = r.checked_shr(1)?;
            node = if r & 1 == 1 {
                frame.parent(parent, &sibling, &node)
            } else {
                frame.parent(parent, &node, &sibling)
            };
            r = parent;
        }
        Some(node)
    }
}

impl fmt::Debug for Public {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lms:{:?}:", self.frame.height)?;
        for byte in self.to_bytes().iter().skip(8) {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Makes a node's LMS keys from one secret: each key from that secret
/// and a nonce, so that a node that lost its state, and with it the
/// nonces it used, makes new keys rather than old ones again.
#[derive(Clone)]
pub struct Mint(Zeroizing<[u8; 32]>);

impl Mint {
    /// The mint of `secret`, which must stay secret.
    #[must_use]
    pub fn new(secret: [u8; 32]) -> Self {
        Self(Zeroizing::new(secret))
    }

    /// The key of `height` for `nonce`. As [`Secret::from_seed`], this
    /// takes seconds for a tall tree.
    #[must_use]
    pub fn secret(&self, nonce: &[u8; 16], height: Height) -> Secret {
        let seed = Zeroizing::new(
            *blake3::Hasher::new_keyed(&self.0)
                .update(nonce)
                .finalize()
                .as_bytes(),
        );
        Secret::from_seed(&seed, height)
    }
}

impl fmt::Debug for Mint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mint(..)")
    }
}

/// One subtree's [`Height::bottom`] levels, leaves first.
struct Subtree {
    /// Which subtree: its leaves are `index * 2^bottom ..`.
    index: u32,
    /// Its levels, leaves first, without its root.
    levels: Vec<Vec<Node>>,
}

/// An LMS secret key: its seed, its leaves' nodes and the upper levels of
/// its tree.
///
/// Each [`Leaf`] signs one message, ever: the caller keeps the state that
/// says which leaves it used.
///
/// It keeps every leaf's node, 24 bytes each, so that signing never hashes
/// a one-time key again: 768 KiB with [`Height::H15`], 24 MiB with
/// [`Height::H20`].
pub struct Secret {
    frame: Frame,
    seed: Zeroizing<Node>,
    /// Every leaf's node, in leaf order.
    leaves: Vec<Node>,
    /// The levels from a subtree's root up to the tree's root, at
    /// `top[level - bottom]`, each in node order.
    top: Vec<Vec<Node>>,
    /// The subtrees it signed or prepared in last, at most two.
    subtrees: Mutex<Vec<Subtree>>,
}

impl Secret {
    /// The key of `height` that `seed` expands to. Computing its root
    /// hashes every one-time public key: with [`Height::H20`] about twenty
    /// seconds on four cores, which it uses.
    #[must_use]
    pub fn from_seed(seed: &[u8; 32], height: Height) -> Self {
        let mut expanded = blake3::Hasher::new_derive_key(EXPAND)
            .update(seed)
            .finalize_xof();
        let mut id = [0; ID_LEN];
        let mut secret = Zeroizing::new([0; N]);
        expanded.fill(&mut id);
        expanded.fill(secret.as_mut_slice());
        let mut key = Self {
            frame: Frame { height, id },
            seed: secret,
            leaves: Vec::new(),
            top: Vec::new(),
            subtrees: Mutex::new(Vec::new()),
        };
        key.leaves = key.every_leaf();
        key.top = key.grow();
        key
    }

    /// The upper levels of the tree, from each subtree's root.
    fn grow(&self) -> Vec<Vec<Node>> {
        let mut level = self.leaves.clone();
        let mut base = self.frame.height.leaves();
        for _ in 0..self.frame.height.bottom() {
            base = base.checked_shr(1).unwrap_or(0);
            level = self.pair(base, &level);
        }
        let mut levels = vec![level];
        while let Some(below) = levels.last().filter(|above| above.len() > 1) {
            base = base.checked_shr(1).unwrap_or(0);
            let above = self.pair(base, below);
            levels.push(above);
        }
        levels
    }

    /// Every leaf's node, computed on every core, a share of the
    /// subtrees each.
    fn every_leaf(&self) -> Vec<Node> {
        let subtrees = self.subtree_count();
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .clamp(1, usize::try_from(subtrees).unwrap_or(1));
        let per = subtrees
            .div_ceil(u32::try_from(threads).unwrap_or(1))
            .max(1);
        let bottom = self.frame.height.bottom();
        let shares: Vec<Range<u32>> = (0..subtrees)
            .step_by(usize::try_from(per).unwrap_or(1))
            .map(|first| {
                let last = first.saturating_add(per).min(subtrees);
                first.checked_shl(bottom).unwrap_or(0)..last.checked_shl(bottom).unwrap_or(0)
            })
            .collect();
        std::thread::scope(|scope| {
            let mut workers = Vec::with_capacity(shares.len());
            for share in &shares {
                let share = share.clone();
                workers.push(scope.spawn(move || self.leaf_nodes(share)));
            }
            // A worker does not panic; should one, its share is computed
            // again here.
            workers
                .into_iter()
                .zip(&shares)
                .flat_map(|(worker, share)| {
                    worker
                        .join()
                        .unwrap_or_else(|_| self.leaf_nodes(share.clone()))
                })
                .collect()
        })
    }

    /// How many subtrees the tree has: `2^(h - bottom)`.
    fn subtree_count(&self) -> u32 {
        let height = self.frame.height;
        height.leaves().checked_shr(height.bottom()).unwrap_or(1)
    }

    /// The nodes of leaves `share`, from their one-time public keys.
    fn leaf_nodes(&self, share: Range<u32>) -> Vec<Node> {
        share
            .filter_map(|q| self.frame.leaf(q, &self.one_time_public(q)))
            .collect()
    }

    /// The node number of the first node of `level` levels above the
    /// leaves, in subtree `index`.
    fn level_base(&self, level: usize, index: u32) -> Option<u32> {
        let level = u32::try_from(level).ok()?;
        let height = self.frame.height;
        let per = 1_u32.checked_shl(height.bottom().checked_sub(level)?)?;
        height
            .leaves()
            .checked_shr(level)?
            .checked_add(index.checked_mul(per)?)
    }

    /// The level above `below`, whose first node is number `base`.
    fn pair(&self, base: u32, below: &[Node]) -> Vec<Node> {
        (base..)
            .zip(below.chunks_exact(2))
            .filter_map(|(r, pair)| match pair {
                [left, right] => Some(self.frame.parent(r, left, right)),
                _ => None,
            })
            .collect()
    }

    /// Subtree `index`'s levels below its root, from its leaves' nodes.
    fn subtree(&self, index: u32) -> Subtree {
        let bottom = self.frame.height.bottom();
        let first = usize::try_from(index.checked_shl(bottom).unwrap_or(0)).unwrap_or(0);
        let count = 1_usize.checked_shl(bottom).unwrap_or(1);
        let leaves = self
            .leaves
            .get(first..first.saturating_add(count))
            .map(<[Node]>::to_vec)
            .unwrap_or_default();
        let mut levels = vec![leaves];
        while let Some(below) = levels.last().filter(|level| level.len() > 2) {
            let Some(base) = self.level_base(levels.len(), index) else {
                break;
            };
            let above = self.pair(base, below);
            levels.push(above);
        }
        Subtree { index, levels }
    }

    /// Chain `chain`'s secret at leaf `q`, as RFC 8554's Appendix A
    /// derives it.
    fn chain_secret(&self, q: u32, chain: u16) -> Zeroizing<Node> {
        Zeroizing::new(self.frame.sha(&[
            &q.to_be_bytes(),
            &chain.to_be_bytes(),
            &[0xff],
            self.seed.as_slice(),
        ]))
    }

    /// Leaf `q`'s one-time public key, `K`.
    fn one_time_public(&self, q: u32) -> Node {
        let mut hasher = Sha256::new();
        hasher.update(self.frame.id);
        hasher.update(q.to_be_bytes());
        hasher.update(D_PBLC);
        for chain in (0_u16..).take(P) {
            let secret = self.chain_secret(q, chain);
            hasher.update(self.frame.chain(q, chain, 0..CHAIN_END, *secret));
        }
        let mut k = [0; N];
        k.iter_mut()
            .zip(hasher.finalize().iter())
            .for_each(|(to, from)| *to = *from);
        k
    }

    /// The public key.
    #[must_use]
    pub fn public(&self) -> Public {
        Public {
            frame: self.frame,
            root: self
                .top
                .last()
                .and_then(|level| level.first())
                .copied()
                .unwrap_or_default(),
        }
    }

    /// Computes ahead of time the subtree [`sign`](Self::sign) will need
    /// for `leaf`, so that signing with it does not wait, and tells
    /// whether the key has the leaf.
    #[must_use = "a key without the leaf cannot sign with it"]
    pub fn prepare(&self, leaf: Leaf) -> bool {
        self.path(leaf).is_some()
    }

    /// The signature of `message` with `leaf`, or `None` past the key's
    /// last leaf. The caller must never sign another message with the
    /// same leaf.
    #[must_use]
    pub fn sign(&self, leaf: Leaf, message: &[u8]) -> Option<Box<[u8]>> {
        let frame = &self.frame;
        let q = leaf.0;
        let path = self.path(leaf)?;
        let randomizer = frame.sha(&[&q.to_be_bytes(), &RANDOMIZER, &[0xff], self.seed.as_slice()]);
        let digest = frame.digest(q, &randomizer, message);
        let mut signature = Vec::with_capacity(frame.height.signature_len());
        signature.extend_from_slice(&q.to_be_bytes());
        signature.extend_from_slice(&OTS_TYPE.to_be_bytes());
        signature.extend_from_slice(&randomizer);
        for (chain, digit) in (0_u16..).zip(Frame::digits(&digest)) {
            let secret = self.chain_secret(q, chain);
            signature.extend_from_slice(&frame.chain(q, chain, 0..digit, *secret));
        }
        signature.extend_from_slice(&frame.height.code().to_be_bytes());
        for node in path {
            signature.extend_from_slice(&node);
        }
        Some(signature.into_boxed_slice())
    }

    /// What `read` makes of subtree `index`, which it computes and keeps,
    /// in place of the oldest of two, unless it has it.
    fn below<T>(&self, index: u32, read: impl FnOnce(&Subtree) -> Option<T>) -> Option<T> {
        let mut subtrees = self.subtrees.lock().unwrap_or_else(PoisonError::into_inner);
        if !subtrees.iter().any(|cached| cached.index == index) {
            subtrees.truncate(1);
            subtrees.insert(0, self.subtree(index));
        }
        subtrees
            .iter()
            .find(|cached| cached.index == index)
            .and_then(read)
    }

    /// The siblings of `leaf`'s nodes from the leaf up to the root's
    /// children: the subtree's from the cache, computed if it is not
    /// there, then the upper levels'.
    fn path(&self, leaf: Leaf) -> Option<Vec<Node>> {
        let frame = &self.frame;
        let mut r = frame.leaf_node(leaf.0)?;
        let index = leaf.0.checked_shr(frame.height.bottom())?;
        let mut path = Vec::with_capacity(usize::try_from(frame.height.levels()).ok()?);
        let below = self.below(index, |subtree| {
            let mut siblings = Vec::with_capacity(subtree.levels.len());
            for (level, nodes) in (0_usize..).zip(&subtree.levels) {
                let base = self.level_base(level, index)?;
                let offset = usize::try_from((r ^ 1).checked_sub(base)?).ok()?;
                siblings.push(*nodes.get(offset)?);
                r = r.checked_shr(1)?;
            }
            Some(siblings)
        })?;
        path.extend(below);
        for nodes in self.top.iter().take(self.top.len().saturating_sub(1)) {
            let base = u32::try_from(nodes.len()).ok()?;
            let offset = usize::try_from((r ^ 1).checked_sub(base)?).ok()?;
            path.push(*nodes.get(offset)?);
            r = r.checked_shr(1)?;
        }
        Some(path)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Secret").field(&self.public()).finish()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{BOTTOM, Height, Leaf, Mint, N, OTS_LEN, PUBLIC_LEN, Public, Secret};

    fn key(height: Height) -> Secret {
        Secret::from_seed(&[7; 32], height)
    }

    #[test]
    fn heights_know_their_signature_length() {
        for height in Height::ALL {
            let levels = usize::try_from(height.levels()).unwrap();
            assert_eq!(
                height.signature_len(),
                4 + OTS_LEN + 4 + levels * N,
                "{height:?}"
            );
            assert_eq!(height.leaves(), 1 << height.levels(), "{height:?}");
        }
        assert_eq!(Height::H20.signature_len(), 1740, "SP 800-208's length");
    }

    /// Re-encodes our signature and public key with the type codes
    /// `hbs-lms` gives SHA-256/192, as a one-level HSS key, which it
    /// checks.
    fn hbs_accepts(public: &Public, message: &[u8], signature: &[u8]) -> bool {
        let lms = match public.height() {
            Height::H5 => 5_u32,
            Height::H10 => 6,
            Height::H15 => 7,
            Height::H20 => 8,
            Height::H25 => 9,
        };
        let mut key = 1_u32.to_be_bytes().to_vec();
        key.extend_from_slice(&lms.to_be_bytes());
        key.extend_from_slice(&3_u32.to_be_bytes());
        key.extend_from_slice(&public.to_bytes()[8..]);
        let mut theirs = 0_u32.to_be_bytes().to_vec();
        theirs.extend_from_slice(&signature[..4]);
        theirs.extend_from_slice(&3_u32.to_be_bytes());
        theirs.extend_from_slice(&signature[8..4 + OTS_LEN]);
        theirs.extend_from_slice(&lms.to_be_bytes());
        theirs.extend_from_slice(&signature[4 + OTS_LEN + 4..]);
        hbs_lms::verify::<hbs_lms::Sha256_192>(message, &theirs, &key).is_ok()
    }

    #[test]
    fn another_implementation_accepts_its_signatures() {
        for height in [Height::H5, Height::H10] {
            let key = key(height);
            let public = key.public();
            let leaves = [0, 1, 63, 64, height.leaves() - 1];
            for (q, signature) in leaves
                .into_iter()
                .filter_map(|q| Some((q, key.sign(Leaf::new(q), b"vote")?)))
            {
                assert!(
                    hbs_accepts(&public, b"vote", &signature),
                    "{height:?} leaf {q}"
                );
                assert!(
                    !hbs_accepts(&public, b"other", &signature),
                    "{height:?} leaf {q}, another message"
                );
            }
        }
    }

    #[test]
    fn a_signature_holds_only_for_its_leaf_message_and_key() {
        let key = key(Height::H10);
        let public = key.public();
        let signature = key.sign(Leaf::new(100), b"vote").unwrap();
        assert_eq!(signature.len(), Height::H10.signature_len(), "length");
        assert!(
            public.verify(Leaf::new(100), b"vote", &signature),
            "its own"
        );
        assert!(
            !public.verify(Leaf::new(101), b"vote", &signature),
            "another leaf"
        );
        assert!(
            !public.verify(Leaf::new(100), b"veto", &signature),
            "another message"
        );
        let stranger = Secret::from_seed(&[8; 32], Height::H10).public();
        assert!(
            !stranger.verify(Leaf::new(100), b"vote", &signature),
            "another key"
        );
        for byte in 0..signature.len() {
            let mut damaged = signature.to_vec();
            damaged[byte] ^= 1;
            assert!(
                !public.verify(Leaf::new(100), b"vote", &damaged),
                "a flipped bit in byte {byte}"
            );
        }
        assert!(
            !public.verify(Leaf::new(100), b"vote", &signature[1..]),
            "a short signature"
        );
    }

    #[test]
    fn signing_is_deterministic_and_preparing_changes_nothing() {
        let key = key(Height::H10);
        let first = key.sign(Leaf::new(500), b"vote").unwrap();
        assert!(key.prepare(Leaf::new(900)), "a leaf of the key");
        assert!(key.prepare(Leaf::new(64)), "another");
        assert!(!key.prepare(Leaf::new(1024)), "past the last");
        assert_eq!(key.sign(Leaf::new(500), b"vote").unwrap(), first, "again");
        assert_eq!(
            Secret::from_seed(&[7; 32], Height::H10).public(),
            key.public(),
            "the same seed, the same key"
        );
    }

    #[test]
    fn signing_stops_at_the_last_leaf() {
        let key = key(Height::H5);
        assert!(key.sign(Leaf::new(31), b"vote").is_some(), "the last leaf");
        assert!(key.sign(Leaf::new(32), b"vote").is_none(), "past it");
    }

    #[test]
    fn a_mint_makes_one_key_per_nonce() {
        let mint = Mint::new([7; 32]);
        let key = |nonce: u8| mint.secret(&[nonce; 16], Height::H5).public();
        assert_eq!(key(1), key(1), "the same nonce");
        assert_ne!(key(1), key(2), "another nonce");
        assert_ne!(
            Mint::new([8; 32]).secret(&[1; 16], Height::H5).public(),
            key(1),
            "another mint"
        );
        assert_eq!(format!("{mint:?}"), "Mint(..)", "no secret in Debug");
    }

    #[test]
    fn public_keys_round_trip() {
        let public = key(Height::H10).public();
        let bytes = public.to_bytes();
        assert_eq!(bytes.len(), PUBLIC_LEN, "length");
        assert_eq!(Public::from_bytes(&bytes), Some(public), "round trip");
        assert_eq!(Public::from_bytes(&bytes[1..]), None, "short");
        let mut other = bytes;
        other[7] = 8;
        assert_eq!(Public::from_bytes(&other), None, "another one-time type");
        other = bytes;
        other[3] = 0x0f;
        assert_eq!(Public::from_bytes(&other), None, "an unknown height");
    }

    #[test]
    fn a_key_signs_across_its_subtrees_in_any_order() {
        let key = key(Height::H10);
        let public = key.public();
        for q in [0, 64, 900, 1, 64, 65, 0, 1023] {
            let signature = key.sign(Leaf::new(q), b"vote").unwrap();
            assert!(public.verify(Leaf::new(q), b"vote", &signature), "leaf {q}");
        }
        assert_eq!(Leaf::new(900).index(), 900, "the index");
    }

    #[test]
    fn a_seed_makes_the_same_key_as_ever() {
        let public = key(Height::H5).public();
        assert_eq!(
            public.to_bytes()[..8],
            [0, 0, 0, 0x0a, 0, 0, 0, 7],
            "the types of the tree and its one-time keys"
        );
        assert_eq!(
            format!("{public:?}"),
            "lms:H5:3faf80b1035e5e255792a61bc5bd30ea3fb7a0a4aa62ce3cc801e154c261a09bdac6230ebbaeb45e",
            "debug"
        );
        assert_eq!(
            format!("{:?}", key(Height::H5)),
            "Secret(lms:H5:3faf80b1035e5e255792a61bc5bd30ea3fb7a0a4aa62ce3cc801e154c261a09bdac6230ebbaeb45e)",
            "secret debug"
        );
    }

    #[test]
    fn subtrees_span_the_bottom_levels() {
        assert_eq!(Height::H20.bottom(), BOTTOM, "a tall tree");
        assert_eq!(Height::H5.bottom(), 5, "a short one is one subtree");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn every_leaf_signs(q in 0_u32..1024, message in proptest::collection::vec(any::<u8>(), 0..64)) {
            let key = Secret::from_seed(&[3; 32], Height::H10);
            let signature = key.sign(Leaf::new(q), &message).unwrap();
            prop_assert!(key.public().verify(Leaf::new(q), &message, &signature), "leaf {q}");
        }
    }
}
