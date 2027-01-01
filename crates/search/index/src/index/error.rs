//! Why an index fails.

use std::io;

use concorde_segment::{BuildError, CorruptSegment, DuplicateField, MergeError};
use oleaph_codec::DecodeError;
use oleaph_infer::EmbedError;

use crate::reader::Unread;

/// Why the index could not take changes in, search or be saved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IndexError {
    /// The embedding model failed on a passage or the query.
    #[error(transparent)]
    Embed(#[from] EmbedError),
    /// The best of what a search found was not read.
    #[error(transparent)]
    Unread(#[from] Unread),
    /// What was asked for is a vector of another length than those of the index.
    #[error("the vectors of the index have another length")]
    Unlike,
    /// A lexical segment could not be written.
    #[error("writing a segment: {0}")]
    Build(#[from] BuildError),
    /// A lexical segment this index wrote reads back damaged.
    #[error("reading a segment: {0}")]
    Corrupt(#[from] CorruptSegment),
    /// Lexical segments could not be merged.
    #[error("merging segments: {0}")]
    Merge(#[from] MergeError),
    /// The lexical schema named a field twice.
    #[error("the lexical schema: {0:?}")]
    Schema(DuplicateField),
    /// The index's files could not be read or written.
    #[error("the index's files: {0}")]
    Io(#[from] io::Error),
    /// A part of the index reads back damaged.
    #[error("reading a part of the index: {0}")]
    Damaged(#[from] DecodeError),
}

impl IndexError {
    /// Whether what the index holds is damaged, so that it fails until it is
    /// made again.
    #[must_use]
    pub const fn is_damage(&self) -> bool {
        matches!(self, Self::Corrupt(_) | Self::Merge(_) | Self::Damaged(_))
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use oleaph_codec::DecodeError;

    use super::IndexError;

    #[test]
    fn what_reads_back_damaged_is_damage() {
        assert!(IndexError::Damaged(DecodeError::Checksum).is_damage());
        assert!(!IndexError::Io(io::Error::other("gone")).is_damage());
    }
}
