//! Why a bucket is not copied, or not brought back.

use std::io;

use oleaph_objects::Refused;

use crate::page::Identity;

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
    /// The archive gives no moment back that is copied, or not right now.
    #[error("the archive holds no moment to copy yet: it does a few rounds later")]
    NotYet,
    /// The copy is not one of an archive.
    #[error("it is a copy of {0}, not of an archive")]
    Unlike(Identity),
}

impl Trouble {
    /// The same for another place, where what is copied is what fails.
    pub(crate) fn for_another(&self) -> Self {
        io::Error::other(self.to_string()).into()
    }
}
