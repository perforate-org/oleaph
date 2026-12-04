//! Why the tree failed.

use oleaph_codec::DecodeError;
use oleaph_pages::{PageId, PagesError};

/// Why the tree could not be read or changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TreeError {
    /// The page store failed.
    #[error(transparent)]
    Pages(#[from] PagesError),
    /// A page does not decode as what the tree expects there.
    #[error("{page} does not decode: {error}")]
    Damaged {
        /// The page.
        page: PageId,
        /// Why.
        error: DecodeError,
    },
    /// The tree tried to write more than a page holds to a page: a bug.
    #[error("{0} would hold more than a page")]
    Overfull(PageId),
    /// A key or value is longer than `u32::MAX` bytes.
    #[error("a key or value of {0} bytes is too long")]
    TooLong(usize),
}

impl TreeError {
    /// `page` does not decode, for `error`.
    pub(crate) const fn damaged(page: PageId) -> impl FnOnce(DecodeError) -> Self {
        move |error| Self::Damaged { page, error }
    }
}
