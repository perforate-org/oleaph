//! Why a field failed.

use std::io;
use std::path::PathBuf;

use oleaph_codec::DecodeError;

/// Why a field could not be written or read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FieldError {
    /// The file could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Leaves to write that are not in the order of their keys or outside
    /// of the field's bounds, or fields that do not lie side by side.
    #[error("leaves or fields out of the order of their keys")]
    Order,
    /// A content to write that the field's [`Naming`](crate::Naming) has no
    /// digest for.
    #[error("a leaf holds what is no content")]
    Unnamed,
    /// The fields a merge was of are no longer all there.
    #[error("the fields merged are no longer there")]
    Stale,
    /// What a plot notes is not what [`tend`](crate::tend) wrote.
    #[error("the note of a plot does not read")]
    Note,
    /// The file, or a part of it, is not what was written.
    #[error("{path} is damaged: {error}")]
    Damaged {
        /// The file.
        path: PathBuf,
        /// Why.
        error: DecodeError,
    },
    /// The field keeps no plot at the place asked for.
    #[error("{path} keeps no plot at {place:#x}")]
    Missing {
        /// The file.
        path: PathBuf,
        /// The place.
        place: u64,
    },
}
