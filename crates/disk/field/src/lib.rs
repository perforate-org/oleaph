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
//! change some, one asks the page what the plot [becomes](Page::becomes)
//! with the digests of what they hold now, which the plot notes, and keeps
//! what they hold elsewhere, until a new field takes the place of the old
//! one with all the changes to it since.
//!
//! [`Fields`] are those of a whole state, side by side. Taking changes in
//! [merges](Fields::merging) some of them at a time, away from the thread
//! that applies writes, so that what is kept elsewhere stays small.
//!
//! How leaves are cut into plots and fields shows in no hash: replicas
//! that write theirs at different times name the same state alike.
//!
//! ```
//! use oleaph_crypto::merkle::{Digest, Stand, Tree};
//! use oleaph_field::{Bounds, Field, FieldId};
//!
//! let dir = tempfile::tempdir()?;
//! let leaves = [("apple", "red"), ("grape", "blue"), ("lemon", "yellow")];
//! let path = dir.path().join("0");
//! let (field, plots) = Field::write(&path, FieldId::new(0), &Bounds::ALL, &leaves)?;
//!
//! // The tree over the field is the tree over its leaves.
//! let mut tree = Tree::new();
//! for plot in plots {
//!     assert!(tree.batch().plant(plot));
//! }
//! let mut whole = Tree::new();
//! for (key, content) in leaves {
//!     whole.insert(key.as_bytes(), Digest::of(content.as_bytes()));
//! }
//! assert_eq!(tree.root(), whole.root());
//!
//! // A read opens the plot of its key.
//! let place = tree.plot(b"grape").unwrap().place();
//! let page = field.read(place)?;
//! assert_eq!(field.content(page.get(b"grape").unwrap())?.as_ref(), b"blue");
//!
//! // So does a write, for the hash of the plot after it.
//! let green = Digest::of(b"green");
//! let becomes = page.becomes(&[(b"apple", Some(green))]).unwrap();
//! whole.insert(b"apple", green);
//! assert_eq!(becomes.hash(), whole.root());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Plot`]: oleaph_crypto::merkle::Plot

mod bounds;
mod error;
mod field;
mod fields;
mod leaves;
mod len;
mod merge;
mod nursery;
mod page;
mod since;
mod tending;

pub use bounds::Bounds;
pub use error::FieldError;
pub use field::{Field, FieldId, Leaf};
pub use fields::Fields;
pub use leaves::Leaves;
pub use merge::{Merged, Merging};
pub use page::{Held, Long, Page};
pub use since::Written;
pub use tending::{leaves, plant, replant, tend};
