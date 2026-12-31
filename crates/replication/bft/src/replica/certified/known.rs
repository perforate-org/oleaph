//! What a height knows of the leaves of the keys it changed, and how a tree
//! over keys takes them in.

use oleaph_crypto::merkle::{Digest, Tree, write};
use oleaph_field::{Fields, Written, tend};
use oleaph_storage::{History, PagedError, Versions};

/// What is known of a key's leaf when a change reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Known {
    /// It is of this digest.
    Digest(Digest),
    /// The key went.
    Gone,
    /// Nothing: it is to be read.
    Unread,
}

impl Known {
    /// The most versions of a key hashed at each change to it. A key
    /// written often keeps thousands: those are read once, however often
    /// it changed.
    const FEW: usize = 4;

    /// The leaf of a key that holds `versions` now.
    pub(super) fn of(versions: Option<&Versions>) -> Self {
        match versions {
            None => Self::Gone,
            Some(versions) if versions.count() <= Self::FEW => {
                Self::Digest(History::from(versions).digest())
            }
            Some(_) => Self::Unread,
        }
    }
}

/// Brings the leaves of `tree` that `written` names, in order, up to date:
/// `fields` are those of the keys it is the tree of.
pub(super) fn write_in(
    tree: &mut Tree,
    written: &[Written],
    fields: Option<&Fields>,
) -> Result<(), PagedError> {
    match fields {
        Some(fields) => tend(tree, written, fields, oleaph_hands::most())?,
        None => write(tree, written, oleaph_hands::most()),
    }
    Ok(())
}
