//! A move of a space from one shard to another.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;

/// A move of a space, as one of its two shards knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    number: u64,
    other: ShardId,
}

impl Move {
    /// The directory's move `number`, of which `other` is the other shard.
    /// No two moves have the same number, and none has zero.
    #[must_use]
    pub const fn new(number: u64, other: ShardId) -> Self {
        Self { number, other }
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.number
    }

    /// The other shard.
    #[must_use]
    pub const fn other(self) -> ShardId {
        self.other
    }

    /// Writes its number, then the other shard's id, `u64` each.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.number.to_le_bytes())?;
        out.write_all(&self.other.get().to_le_bytes())
    }

    /// Reads what [`Move::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            number: reader.read()?,
            other: ShardId::new(reader.read()?),
        })
    }
}
