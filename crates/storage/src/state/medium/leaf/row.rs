//! The versions of a key as the tree over them holds them.

use oleaph_codec::DecodeError;
use oleaph_crypto::merkle::Digest;

use crate::state::Version;

/// The key of `version` in the tree over a key's older versions.
pub(super) const fn label(version: Version) -> [u8; 8] {
    version.get().to_be_bytes()
}

/// What a version writes before the value, if it wrote one.
pub(super) const fn tag(value: Option<&[u8]>) -> &'static [u8] {
    match value {
        None => &[0],
        Some(_) => &[1],
    }
}

/// What `content`, all that a version wrote, holds.
pub(super) fn wrote(content: &[u8]) -> Result<Option<&[u8]>, DecodeError> {
    match content.split_first() {
        Some((0, [])) => Ok(None),
        Some((0, _)) => Err(DecodeError::Trailing),
        Some((1, value)) => Ok(Some(value)),
        Some((other, _)) => Err(DecodeError::Tag(*other)),
        None => Err(DecodeError::Truncated),
    }
}

/// All that a version wrote, as [`wrote`] reads it.
pub(super) fn content(value: Option<&[u8]>) -> Vec<u8> {
    [tag(value), value.unwrap_or_default()].concat()
}

/// The digest of what a version wrote.
pub(super) fn digest(value: Option<&[u8]>) -> Digest {
    Digest::of_parts([tag(value), value.unwrap_or_default()])
}
