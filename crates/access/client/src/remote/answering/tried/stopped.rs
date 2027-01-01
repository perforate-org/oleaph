//! Where a call of an app stopped that whoever proposed it makes again.
//!
//! ```text
//! stopped = 0 wanted places | 1
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Destinations, Wanted};

/// Why a call of an app did nothing yet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stopped {
    /// It awaits the answers to these requests, of an app that may call out to
    /// these places: it is to be made again with them.
    Wants(Box<Wanted>, Destinations),
    /// Another, which awaits an answer itself, holds what it touches, or what
    /// it read changed as it was written: it is to be made again as it is.
    InTheWay,
}

/// The tag of [`Stopped::Wants`].
const WANTS: u8 = 0;
/// The tag of [`Stopped::InTheWay`].
const IN_THE_WAY: u8 = 1;

impl Stopped {
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Wants(wanted, places) => {
                out.push(WANTS);
                wanted.encode(out).map_err(io::Error::other)?;
                places.encode(out).map_err(io::Error::other)
            }
            Self::InTheWay => {
                out.push(IN_THE_WAY);
                Ok(())
            }
        }
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            WANTS => {
                let wanted = Box::new(Wanted::decode(reader)?);
                Ok(Self::Wants(wanted, Destinations::decode(reader)?))
            }
            IN_THE_WAY => Ok(Self::InTheWay),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
