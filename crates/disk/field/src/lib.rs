//! Files of plots: the leaves of a shard's state tree on disk, values and
//! hashes together.
//!
//! A shard's state tree ([`oleaph_crypto::merkle`]) orders its leaves by
//! their keys, as the state itself does. So one read of a few KiB can hold
//! a whole subtree of it: the keys, what each holds, and the hash of every
//! few of them, from which the subtree's own hash follows. Such a subtree
//! is a [`Plot`] of the tree in memory, which keeps only what is above.
//!
//! A [`Field`] is a file of the plots of a range of keys, written once and
//! never again. To read a key, one opens the [`Page`] of its plot. To
//! change some, one [tends](tend) the tree with the digests of what they
//! hold now, which their plots note, and keeps what they hold elsewhere,
//! until a new field takes the place of the old one with all the changes to
//! it since.
//!
//! Long contents lie apart from the pages, in files that fields written later
//! go on naming: so a field takes changes in without what did not change being
//! written again.
//!
//! [`Fields`] are those of a whole state, side by side. Taking changes in
//! [merges](Fields::merging) some of them at a time, away from the thread
//! that applies writes, so that what is kept elsewhere stays small.
//!
//! How leaves are cut into plots and fields shows in no hash: replicas
//! that write theirs at different times name the same state alike.
//!
//! ```
//! use std::num::NonZeroUsize;
//!
//! use oleaph_crypto::merkle::{Digest, Tree};
//! use oleaph_field::{Bounds, Fields, Naming, tend};
//!
//! let dir = tempfile::tempdir()?;
//! let leaves = [("apple", "red"), ("grape", "blue"), ("lemon", "yellow")];
//! let mut fields = Fields::open(dir.path(), Bounds::ALL, &[], Naming::WHOLE)?;
//! let new = leaves.map(|(key, content)| (key.into(), Some(content.into())));
//! let merged = fields.merging(0..0).write(new)?;
//! fields.install(&merged)?;
//!
//! // The tree over the fields is the tree over their leaves.
//! let mut tree = Tree::new();
//! for plot in merged.plots() {
//!     assert!(tree.batch().plant(plot.clone()));
//! }
//! let mut whole = Tree::new();
//! for (key, content) in leaves {
//!     whole.insert(key.as_bytes(), Digest::of(content.as_bytes()));
//! }
//! assert_eq!(tree.root(), whole.root());
//!
//! // A read opens the plot of its key.
//! assert_eq!(fields.get(b"grape")?.as_deref(), Some(&b"blue"[..]));
//!
//! // So does a write, for the hash of the plot after it.
//! let green = Digest::of(b"green");
//! let written = [(b"apple".to_vec(), Some(green))];
//! tend(&mut tree, &written, &fields, NonZeroUsize::MIN)?;
//! whole.insert(b"apple", green);
//! assert_eq!(tree.root(), whole.root());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Plot`]: oleaph_crypto::merkle::Plot

mod bounds;
mod error;
mod field;
mod fields;
mod leaves;
mod merge;
mod naming;
mod nursery;
mod page;
mod since;
mod strip;
mod tending;

pub use bounds::Bounds;
pub use error::FieldError;
pub use field::{Dated, Field, FieldId, Leaf};
pub use fields::Fields;
pub use leaves::Leaves;
pub use merge::{Merged, Merging};
pub use naming::Naming;
pub use oleaph_crypto::merkle::Written;
pub use page::{Held, Long, Page};
pub use strip::StripName;
pub use tending::{cut, leaves, plant, replant, sow, tend};
