//! Why the page store failed.

use std::io;
use std::path::{Path, PathBuf};

use oleaph_codec::DecodeError;
use oleaph_wal::loss;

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
    /// What tells where a file's pages are does not decode.
    #[error("the end of {path} does not decode: {error}")]
    Tail {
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
    /// The space holds neither the checkpoint asked for nor a staged one
    /// just after it.
    #[error("the space holds checkpoint {held}, not {wanted}")]
    Unmatched {
        /// The newest checkpoint it holds.
        held: u64,
        /// The one asked for.
        wanted: u64,
    },
    /// The space to fork into was checkpointed already.
    #[error("the space to fork into holds a checkpoint of its own")]
    Taken,
}

impl PagesError {
    /// Has whoever opens the file at `path` next know that a read of it
    /// failed so, if the disk lost a part of it.
    pub(crate) fn note(&self, path: &Path) {
        if self.is_loss() {
            loss::spoil(path);
        }
    }

    /// Whether the disk lost what was written to it, as far as this tells.
    #[must_use]
    pub fn is_loss(&self) -> bool {
        match self {
            Self::Io(error) => loss::unread(error),
            Self::Current(error) | Self::Tail { error, .. } => loss::misread(*error),
            Self::Damaged { .. } => true,
            Self::Stale | Self::Unmatched { .. } | Self::Taken => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PagesError;
    use crate::PageId;

    #[test]
    fn a_damaged_page_is_lost_and_a_stale_checkpoint_is_not() {
        let damaged = PagesError::Damaged {
            path: "pages".into(),
            page: PageId::new(1),
        };
        assert!(damaged.is_loss());
        assert!(!PagesError::Stale.is_loss());
        assert!(!PagesError::Taken.is_loss());
    }
}
