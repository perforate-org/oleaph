//! Reads of keys by where they stand in key order: a sorted set by rank
//! and score, a list by index, and any span by position, or as much of it
//! as was read at once. A crash fault
//! tolerant shard's leader counts the keys down its tree, so each takes a
//! few steps however far in it reaches.

use std::io;

use oleaph_codec::{DecodeError, Reader};

mod indexing;
pub(super) mod pairs;
mod ranking;
mod slicing;
mod swept;
mod worded;

pub use self::indexing::{Indexed, Indexing};
pub use self::ranking::{Ask, Ranked, Ranking, Sorted, Standing};
pub use self::slicing::{Known, Slice, Sliced, Slicing};
pub use self::swept::Swept;
pub use self::worded::{Fit, Fits, ModelDigest, Wording};
pub(super) use self::worded::{put_fits, read_fits};

/// A read by place, or what it found, as it is sent after its tag.
pub(super) trait Body: Sized {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()>;

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// Where a member stands in a window's order: counted from its first
/// member, or back from its last, as Redis counts a negative index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// This many after the first: 0 is the first.
    Ahead(u64),
    /// This many before the last: 0 is the last.
    Behind(u64),
}

/// The most members a window reads: a reply must fit in one message.
pub const MOST_RANKED: u64 = 1 << 16;

const AHEAD: u8 = 1;
const BEHIND: u8 = 2;

impl Place {
    fn encode(self, out: &mut Vec<u8>) {
        let (tag, at) = match self {
            Self::Ahead(at) => (AHEAD, at),
            Self::Behind(at) => (BEHIND, at),
        };
        out.push(tag);
        out.extend_from_slice(&at.to_le_bytes());
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            AHEAD => Self::Ahead(reader.read()?),
            BEHIND => Self::Behind(reader.read()?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}
