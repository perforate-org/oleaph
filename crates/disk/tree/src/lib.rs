//! A B+tree over Oleaph DB's page store: byte keys to byte values, kept in
//! 4 KiB pages.
//!
//! [`Tree`] keeps its nodes in an [`oleaph_pages::Pages`] store, so a
//! change to the tree is a change to a few pages, which the store keeps in
//! memory until its next checkpoint. Page 0 is the tree's head: its root,
//! its free pages and how many keys it holds. Keys and values of any
//! length up to `u32::MAX` bytes fit: the first bytes stay in the node
//! and the rest go to a chain of overflow pages.
//!
//! ```
//! use std::ops::Bound;
//!
//! use oleaph_pages::{Install, Pages};
//! use oleaph_tree::{Stored, Tree};
//!
//! let dir = tempfile::tempdir()?;
//! let mut tree = Tree::open(Pages::open(dir.path())?)?;
//! assert_eq!(tree.insert(b"b", b"2")?, Stored::Added);
//! tree.insert(b"a", b"1")?;
//! assert_eq!(tree.insert(b"b", b"two")?, Stored::Replaced);
//! assert_eq!(tree.get(b"b")?, Some(b"two".to_vec()));
//!
//! let all: Vec<_> = tree
//!     .range(Bound::Unbounded, Bound::Unbounded)
//!     .collect::<Result<_, _>>()?;
//! assert_eq!(all, [(b"a".to_vec(), b"1".to_vec()), (b"b".to_vec(), b"two".to_vec())]);
//!
//! // Checkpoint the store, and the tree opens from it again.
//! let mut pages = tree.into_pages()?;
//! let written = pages.freeze(Vec::new()).expect("none frozen").write()?;
//! let listing = pages.installing(Install::Checkpoint(written))?;
//! pages.adopt(listing)?;
//! drop(pages);
//! let tree = Tree::open(Pages::open(dir.path())?)?;
//! assert_eq!(tree.len(), 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod error;
mod node;
mod nodes;
mod payload;
mod range;
mod space;
mod tally;
mod tree;
mod value;
mod view;

pub use error::TreeError;
pub use range::{Range, Values};
pub use space::Checkpoints;
pub use tally::{Life, Tally, Upkeep};
pub use tree::{Checkpointed, Removed, Stored, Tree};
pub use value::{Change, Value};
