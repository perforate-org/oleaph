//! Copies of Oleaph Storage's buckets and of a cluster's archive at places
//! outside the cluster, such as buckets of other providers, and bringing them
//! back from there.
//!
//! A [`Keeper`] reads the buckets that are to be copied
//! ([`oleaph_objects::Copying::keep`]) and has each of their [`Place`]s hold
//! what they hold. [`Archiving`] copies the files of an archive that give its
//! last moment back, which are an archive too: each is an object of the copy,
//! whose key is its folder and name. [`Copies`] reads the places alone: the cluster may be gone.
//!
//! | File | Holds |
//! |------|-------|
//! | `copy/<copy>/bundle/<file>` | chunks, up to 256 MiB of them, and which |
//! | `copy/<copy>/page/<moment>-<file>` | what the original held at the moment, whole or since the page before, and where the chunks lie |
//! | `copy/<copy>/mark/<file>` | that someone is about to remove files |
//! | `recovery/<name>` | the keys that seal the files, for a recovery key |
//!
//! Every file is put once, under a name no other has, so nothing is asked of a
//! place but that a file put is there: neither locks nor writes on a
//! condition. Bundles are put before the pages that name them. Two keepers of
//! one original put pages side by side, and each page says all it needs.
//! `specs/keeping` says why that is enough, removing files included.
//!
//! What a page says is not a snapshot: the objects are read in order while
//! others write. Each is one that the bucket held while the copy was made.
//!
//! Each file is a content addressable archive (`CARv1`) of sealed blocks: what
//! a network that addresses contents takes as it is. Its name has the hash of
//! its bytes, by which whoever has no key tells whether it is whole.

mod copies;
mod head;
mod keeper;
mod name;
mod page;
mod place;
mod sealed;
mod state;
mod trouble;

pub use copies::{Brought, Copies, Kept};
pub use head::Holds;
pub use keeper::archiving::{Archiving, Due, Filing};
pub use keeper::{Keeper, Report};
pub use page::Identity;
pub use place::audit::{Finding, Mended};
pub use place::pruning::{Pruned, prune};
pub use place::tending::{Carried, Checked, carry, check};
pub use place::{Files, Place};
pub use trouble::Trouble;

#[cfg(test)]
mod tests;
