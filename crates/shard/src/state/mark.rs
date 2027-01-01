//! Where a chunk of a state ends.

use oleaph_codec::DecodeError;

const HEAD: u8 = 0;
const KEY: u8 = 1;
const KEYS: u8 = 2;
const PAGES: u8 = 3;

/// Where cutting a state into chunks got to, to cut the chunks after it:
/// see [`ShardStateOn::chunks_after`](super::ShardStateOn::chunks_after).
/// Marks order as what they come after does in the state.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Mark {
    /// The end of the head.
    Head,
    /// The last key of a chunk of keys.
    Key(Vec<u8>),
    /// The end of the keys, where the graph's pages begin.
    Keys,
    /// The last page of a chunk of the graph's pages.
    Pages(oleaph_graph::Mark),
}

impl Mark {
    /// Its bytes, one or more, whose order is that of the marks.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Head => vec![HEAD],
            Self::Key(key) => [&[KEY], key.as_slice()].concat(),
            Self::Keys => vec![KEYS],
            Self::Pages(mark) => [&[PAGES], mark.in_order().as_slice()].concat(),
        }
    }

    /// The mark of the bytes [`Mark::to_bytes`] gave.
    ///
    /// # Errors
    ///
    /// When `bytes` are not such.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (tag, rest) = bytes.split_first().ok_or(DecodeError::Truncated)?;
        match (*tag, rest) {
            (HEAD, []) => Ok(Self::Head),
            (KEY, key) => Ok(Self::Key(key.to_vec())),
            (KEYS, []) => Ok(Self::Keys),
            (PAGES, mark) => Ok(Self::Pages(oleaph_graph::Mark::from_ordered(mark)?)),
            (HEAD | KEYS, _) => Err(DecodeError::Trailing),
            (tag, _) => Err(DecodeError::Tag(tag)),
        }
    }
}

/// A chunk of a state, and the mark it ends at.
pub type Marked = (Vec<u8>, Mark);
