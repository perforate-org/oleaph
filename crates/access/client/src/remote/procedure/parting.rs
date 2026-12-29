//! What a controller that installs an app asks of the parts of apps' bodies
//! that a shard holds, as [`Call::Parting`](crate::remote::Call::Parting).
//!
//! ```text
//! asked = 1 (0 | 1 app) | count u32 | digest*  |  2 digest
//! told  = 1 count u32 | lacked*  |  2 0  |  2 1 packed
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{AppName, Digest, Lacked, Packed};

use super::utf8;
use crate::remote::{PARTED, PARTING, put_count};

const LACKING: u8 = 1;
const HELD: u8 = 2;

/// What a controller asks of the parts of apps' bodies a shard holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Parting {
    /// Which of the parts of these digests the shard does not hold: a
    /// [`Parted::Lacking`]. It is asked before a body is sent, and those alone
    /// are sent.
    Lacking {
        /// The app whose next version they make, in their order, if they are
        /// to be packed over those of the version before.
        app: Option<AppName>,
        /// The parts.
        parts: Vec<Digest>,
    },
    /// The part of this digest, packed as the shard holds it, to pack
    /// another over: a [`Parted::Held`].
    Held(Digest),
}

impl Parting {
    /// Appends the question, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(PARTING);
        match self {
            Self::Lacking { app, parts } => {
                out.push(LACKING);
                out.push(u8::from(app.is_some()));
                if let Some(app) = app {
                    put_bytes(out, app.as_str().as_bytes())?;
                }
                put_count(out, parts.len())?;
                for part in parts {
                    part.encode(out);
                }
            }
            Self::Held(digest) => {
                out.push(HELD);
                digest.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Parting::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LACKING => {
                let app = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)?),
                    other => return Err(DecodeError::Tag(other)),
                };
                let parts = read_all(reader, Digest::decode)?;
                Ok(Self::Lacking { app, parts })
            }
            HELD => Digest::decode(reader).map(Self::Held),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The answer to a [`Parting`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Parted {
    /// The parts the shard lacks, and what to pack each over.
    Lacking(Vec<Lacked>),
    /// The part, or `None` when the shard holds none of the digest.
    Held(Option<Packed>),
}

impl Parted {
    /// Appends the answer, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(PARTED);
        match self {
            Self::Lacking(lacked) => {
                out.push(LACKING);
                put_count(out, lacked.len())?;
                for part in lacked {
                    part.encode(out);
                }
                Ok(())
            }
            Self::Held(part) => {
                out.extend_from_slice(&[HELD, u8::from(part.is_some())]);
                part.as_ref()
                    .map_or(Ok(()), |part| put_bytes(out, part.bytes()))
            }
        }
    }

    /// Reads what [`Parted::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LACKING => read_all(reader, Lacked::decode).map(Self::Lacking),
            HELD => match reader.read::<u8>()? {
                0 => Ok(Self::Held(None)),
                1 => Ok(Self::Held(Some(Packed::kept(reader.bytes()?)))),
                other => Err(DecodeError::Tag(other)),
            },
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Reads as many as a count says of what `read` reads.
fn read_all<T>(
    reader: &mut Reader<'_>,
    read: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    // Nothing is set aside for the count: one past the bytes left ends at
    // the first that is not there.
    let mut all = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        all.push(read(reader)?);
    }
    Ok(all)
}
