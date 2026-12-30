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
mod hash;
pub mod len;
#[cfg(verus_keep_ghost)]
mod model;
mod plot;
mod sketch;
mod stand;
mod tree;
mod twig;
mod witness;

use hash::{empty, fork, leaf};

pub use dense::{Branches, Dense};
pub use hash::{Content, Digest};
pub use plot::Plot;
pub use sketch::{Drawn, Known, Part, Sketch};
pub use stand::{Reach, Stand, between, cut, parting};
pub use tree::{Batch, Sealed, Tree, Written, tend, write};
pub use twig::{Path, Twig};
pub use witness::{Invalid, Witness};

/// Leaves of a tree, in the order of their keys: each with its key and the
/// digest of its content.
pub type Leaves = Vec<(Vec<u8>, Digest)>;
