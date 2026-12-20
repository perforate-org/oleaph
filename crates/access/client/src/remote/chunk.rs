//! Chunks: the pieces of a large value that the replicas of a shard hold
//! beside its history, each named by its BLAKE3 hash. The history names
//! them; the replicas hold the bytes.
//!
//! ```text
//! call  = hold  bytes(chunk)
//!       | chunk name[32]
//! reply = held  name[32]
//!       | chunk 0 | 1 bytes(chunk)
//! ```

use std::str::FromStr;
use std::{fmt, io};

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{NONE, SOME};

/// The most bytes a chunk holds: 1 MiB.
pub const MOST_CHUNK: usize = 1 << 20;

/// The name of a chunk: the BLAKE3 hash of its bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkName([u8; 32]);

impl ChunkName {
    /// The name of the chunk that holds `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// The name whose hash is `hash`.
    #[must_use]
    pub const fn from_bytes(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The hash the name is.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Reads a name: its 32 bytes.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

impl fmt::Display for ChunkName {
    /// The hash in lowercase hexadecimal.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// Text that is not a chunk's name: 64 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a chunk's name")]
#[non_exhaustive]
pub struct NotAChunkName;

/// Reads the name [`ChunkName`]'s `Display` writes.
impl FromStr for ChunkName {
    type Err = NotAChunkName;

    fn from_str(text: &str) -> Result<Self, NotAChunkName> {
        blake3::Hash::from_hex(text)
            .map(|hash| Self(*hash.as_bytes()))
            .map_err(|_| NotAChunkName)
    }
}

impl fmt::Debug for ChunkName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ChunkName({self})")
    }
}

/// The bytes of one chunk: at least one, at most [`MOST_CHUNK`].
#[derive(Clone, PartialEq, Eq)]
pub struct Chunk {
    bytes: Vec<u8>,
}

impl Chunk {
    /// The chunk that holds `bytes`, or `None` when there are none or more
    /// than [`MOST_CHUNK`].
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty() && bytes.len() <= MOST_CHUNK).then_some(Self { bytes })
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> ChunkName {
        ChunkName::of(&self.bytes)
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Its bytes, taken.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Reads what [`put_chunk`] wrote after its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.bytes()?.to_vec()).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Debug for Chunk {
    /// Its name and length, not its bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chunk")
            .field("name", &self.name())
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// Writes `tag`, then `chunk`: `bytes(chunk)`.
pub(super) fn put_chunk(out: &mut Vec<u8>, tag: u8, chunk: &Chunk) -> io::Result<()> {
    out.push(tag);
    put_bytes(out, &chunk.bytes)
}

/// Writes `tag`, then `name`: its 32 bytes.
pub(super) fn put_name(out: &mut Vec<u8>, tag: u8, name: ChunkName) {
    out.push(tag);
    out.extend_from_slice(name.as_bytes());
}

/// Writes a chunk that may be absent: `0`, or `1` and the chunk.
pub(super) fn put_found(out: &mut Vec<u8>, found: Option<&Chunk>) -> io::Result<()> {
    match found {
        None => out.push(NONE),
        Some(chunk) => put_chunk(out, SOME, chunk)?,
    }
    Ok(())
}

/// Reads what [`put_found`] wrote.
pub(super) fn read_found(reader: &mut Reader<'_>) -> Result<Option<Chunk>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => Ok(Some(Chunk::decode(reader)?)),
        other => Err(DecodeError::Tag(other)),
    }
}
