//! How a namespace stands with the shard it pays: whether it owes for what it
//! holds there.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

const GOOD: u8 = 0;
const OWING: u8 = 1;
const ENDED: u8 = 2;

/// How a namespace stands with the shard it pays, as the shard wrote it down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// It owes nothing that the shard was asked to see to.
    #[default]
    Good,
    /// It holds what nobody pays for, and did in this second of the shard's
    /// clock.
    Owing(u64),
    /// It owed for too long: it is to be erased, and takes no more pay.
    Ended,
}

impl Standing {
    /// Writes a tag, 0 good, 1 owing or 2 ended, and of one that owes since
    /// when, `u64`.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Good => out.write_all(&[GOOD]),
            Self::Owing(since) => {
                out.write_all(&[OWING])?;
                out.write_all(&since.to_le_bytes())
            }
            Self::Ended => out.write_all(&[ENDED]),
        }
    }

    /// Reads what [`Standing::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            GOOD => Ok(Self::Good),
            OWING => reader.read().map(Self::Owing),
            ENDED => Ok(Self::Ended),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Standing;

    #[test]
    fn standings_read_back_and_nothing_else_does() {
        for standing in [Standing::Good, Standing::Owing(7 << 40), Standing::Ended] {
            let mut bytes = Vec::new();
            standing.encode(&mut bytes).unwrap();
            let read = Standing::decode(&mut Reader::new(&bytes));
            assert!(matches!(read, Ok(read) if read == standing), "{standing:?}");
        }
        let garbled = Standing::decode(&mut Reader::new(&[3]));
        assert!(matches!(garbled, Err(DecodeError::Tag(3))), "{garbled:?}");
    }
}
