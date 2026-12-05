//! Why the page store failed.

use std::io;
use std::path::PathBuf;

use oleaph_codec::DecodeError;

use crate::PageId;

/// Why a page could not be read or a checkpoint could not be kept.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PagesError {
    /// A file could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The list of the checkpoint's files does not decode.
    #[error("the checkpoint's list of files does not decode: {0}")]
    Current(DecodeError),
    /// A file's header does not decode.
    #[error("the header of {path} does not decode: {error}")]
    Header {
        /// The file.
        path: PathBuf,
        /// Why.
        error: DecodeError,
    },
    /// A page in a file does not match its checksum.
    #[error("{page} in {path} does not match its checksum")]
    Damaged {
        /// The file.
        path: PathBuf,
        /// The page.
        page: PageId,
    },
    /// What was written is not for the checkpoint this space waits for.
    #[error("the overlay written is not the one this space froze")]
    Stale,
    /// The space to fork into was checkpointed already.
    #[error("the space to fork into holds a checkpoint of its own")]
    Taken,
}
