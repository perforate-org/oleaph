//! What a header says of the commands its block carries: how many bytes,
//! and their hash, so that the header is as long whatever it carries.

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Placed};

/// How long a hash is.
const HASH_LEN: usize = 32;

/// The hash that stands for none.
const NO_HASH: [u8; HASH_LEN] = [0; HASH_LEN];

/// What a payload is encoded as.
mod tag {
    pub(super) const EMPTY: u8 = 0;
    pub(super) const INLINE: u8 = 1;
    pub(super) const EXTERNAL: u8 = 2;
}

/// The commands a block carries, by their hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Payload {
    /// None.
    Empty,
    /// Commands that travel with the block.
    Inline(Carried),
    /// Commands that travel apart from the block, which is no shorter
    /// for them.
    External(Carried),
}

/// Commands a block carries: how many bytes, and their hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Carried {
    len: u32,
    digest: Digest,
}

impl Carried {
    /// `len` bytes of commands with the hash `digest`.
    #[must_use]
    pub const fn new(len: u32, digest: Digest) -> Self {
        Self { len, digest }
    }

    /// How many bytes the commands are.
    #[must_use]
    pub const fn size(self) -> u32 {
        self.len
    }

    /// Their hash.
    #[must_use]
    pub const fn digest(self) -> Digest {
        self.digest
    }
}

impl Payload {
    /// The commands that travel apart from the block, if it names any.
    #[must_use]
    pub const fn apart(self) -> Option<Carried> {
        match self {
            Self::External(named) => Some(named),
            Self::Empty | Self::Inline(_) => None,
        }
    }

    /// Whether `placed` shows `command` to be one of the commands that
    /// travel with the block: never for commands that travel apart,
    /// whose hash is of all their bytes.
    #[must_use]
    pub fn holds(self, placed: &Placed, command: &[u8]) -> bool {
        match self {
            Self::Inline(carried) => placed.root(command) == Some(carried.digest),
            Self::Empty | Self::External(_) => false,
        }
    }

    /// Appends it: a tag, the length and the hash, zero where there is
    /// none.
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        let (tag, len, digest) = match self {
            Self::Empty => (tag::EMPTY, 0, NO_HASH),
            Self::Inline(carried) => (tag::INLINE, carried.len, *carried.digest.as_bytes()),
            Self::External(carried) => (tag::EXTERNAL, carried.len, *carried.digest.as_bytes()),
        };
        out.push(tag);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&digest);
    }

    /// Reads a payload written by [`Payload::encode`]: no other bytes are
    /// one.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        let len: u32 = reader.read()?;
        let digest: [u8; HASH_LEN] = reader.read()?;
        let carried = Carried::new(len, Digest::new(digest));
        match tag {
            tag::EMPTY if len == 0 && digest == NO_HASH => Ok(Self::Empty),
            tag::EMPTY => Err(DecodeError::Invalid),
            tag::INLINE => Ok(Self::Inline(carried)),
            tag::EXTERNAL => Ok(Self::External(carried)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
