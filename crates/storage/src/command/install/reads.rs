//! How many nodes answer the calls of an app that only read.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// How many members of a Byzantine fault tolerant shard answer a call of an
/// app that only reads, when it comes to a node that keeps the shard.
///
/// Whoever asks a node over HTTP takes that node's word for the reply it
/// passes on. What more members running the call adds is that a fault of that
/// one node, such as damage to the data it keeps, does not go unnoticed. An
/// app that would rather have the speed goes without.
///
/// A client that is in no such node has the members agree, whatever an app
/// chose: it would take the word of one member that may lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Reads {
    /// Enough of them that one at least is honest, alike: the default.
    #[default]
    Agreed,
    /// The node that was asked, alone.
    OneNode,
}

/// Text that names no [`Reads`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("reads are `agreed` or `one-node`")]
pub struct BadReads;

impl FromStr for Reads {
    type Err = BadReads;

    fn from_str(name: &str) -> Result<Self, BadReads> {
        match name {
            "agreed" => Ok(Self::Agreed),
            "one-node" => Ok(Self::OneNode),
            _ => Err(BadReads),
        }
    }
}

/// `agreed` or `one-node`.
impl fmt::Display for Reads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Agreed => "agreed",
            Self::OneNode => "one-node",
        })
    }
}

/// The tag of [`Reads::Agreed`].
const AGREED: u8 = 0;
/// The tag of [`Reads::OneNode`].
const ONE_NODE: u8 = 1;

impl Reads {
    /// Appends its tag.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Agreed => AGREED,
            Self::OneNode => ONE_NODE,
        });
    }

    /// Reads what [`Reads::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is no such tag.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            AGREED => Ok(Self::Agreed),
            ONE_NODE => Ok(Self::OneNode),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{BadReads, Reads};

    #[test]
    fn reads_are_as_they_show_and_as_they_are_written() {
        for (reads, name) in [(Reads::Agreed, "agreed"), (Reads::OneNode, "one-node")] {
            assert_eq!(reads.to_string(), name);
            assert_eq!(name.parse(), Ok(reads));
            let mut out = Vec::new();
            reads.encode(&mut out);
            assert_eq!(Reads::decode(&mut Reader::new(&out)), Ok(reads));
        }
        assert_eq!(Reads::default(), Reads::Agreed);
        assert_eq!("one".parse::<Reads>(), Err(BadReads));
        assert_eq!(
            Reads::decode(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2))
        );
    }
}
