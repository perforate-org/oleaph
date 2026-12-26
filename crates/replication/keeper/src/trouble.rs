//! Why a bucket is not copied, or not brought back.

use std::io;

use oleaph_objects::Refused;

/// Why a bucket is not copied to a place this time, or not brought back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Trouble {
    /// A place cannot be read or written, or gives back something else than
    /// was put there.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The bucket cannot be read or written.
    #[error(transparent)]
    Catalog(#[from] Refused),
    /// The keeper was told of no such place.
    #[error("the keeper knows no such place")]
    Unknown,
    /// Files are being removed there: it is copied again after.
    #[error("files are being removed there")]
    Marked,
    /// So long passed since the place was looked at that files counted on may
    /// be gone: it is looked at anew next time.
    #[error("it took too long")]
    Slow,
    /// No place has a bundle any more that this one lacks: its chunks are
    /// copied anew next time.
    #[error("no place has the bundle {0} any more")]
    Gone(String),
    /// A page that says which files are needed still cannot be read, so none is
    /// removed.
    #[error("the page {0}, which says what is needed still, is damaged or gone: none is removed")]
    Unread(String),
    /// No place has such a copy, of that moment or before.
    #[error("no place has a copy of it from then")]
    NoCopy,
}
