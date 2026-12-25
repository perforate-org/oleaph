//! Why an index fails.

use std::io;

use concorde_segment::{BuildError, CorruptSegment, DuplicateField, MergeError};
use oleaph_codec::DecodeError;
use oleaph_infer::EmbedError;

/// Why the index could not take changes in, search or be saved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IndexError {
    /// The embedding model failed on a passage or the query.
    #[error(transparent)]
    Embed(#[from] EmbedError),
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
    /// A document's text cuts into more passages than a passage number
    /// holds.
    #[error("a document has more than {} passages", u16::MAX)]
    TooManyPassages,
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
    use oleaph_codec::DecodeError;

    use super::IndexError;

    #[test]
    fn what_reads_back_damaged_is_damage() {
        assert!(IndexError::Damaged(DecodeError::Checksum).is_damage());
        assert!(!IndexError::TooManyPassages.is_damage());
    }
}
