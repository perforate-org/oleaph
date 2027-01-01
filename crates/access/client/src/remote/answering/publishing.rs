//! What is asked of a member of a Byzantine fault tolerant shard for the jobs
//! that put versions of its apps, as
//! [`Call::Publish`](crate::remote::Call::Publish).
//!
//! ```text
//! asked = 1 0  |  1 1 publisher [u8; 16]  |  2 app  |  3 pass [u8; 32]
//!       | 4 bytes(delivery)  |  6 app
//! told  = 1 count u32 | (publisher [u8; 16] standing)*  |  2 turn u64
//!       | 3 0  |  3 1 count u32 | lacked*  |  4  |  5 bytes(why)
//!       | 6 bytes(history)
//! ```

use std::io;

use oleaph_changes::History;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_jobs::PublisherId;
use oleaph_meta::Standing;
use oleaph_storage::{AppName, Lacked};

use super::parting::read_all;
use crate::remote::procedure::utf8;
use crate::remote::{NOTED, PUBLISH, put_count};

const PUBLISHERS: u8 = 1;
const TURN: u8 = 2;
const LACKING: u8 = 3;
const DELIVERY: u8 = 4;
const TAKEN: u8 = 4;
const REFUSED: u8 = 5;
const HISTORY: u8 = 6;
const HEARD: u8 = 7;

const NONE: u8 = 0;
const SOME: u8 = 1;

/// What is asked of a shard for the jobs that put versions of its apps.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Publishing {
    /// Who its publishers are, or how the one with this number stands: a
    /// [`Noted::Publishers`].
    Publishers(Option<PublisherId>),
    /// How often the live version of this app has changed: a
    /// [`Noted::Turn`].
    Turn(AppName),
    /// The newest changes of the versions of this app: a [`Noted::History`].
    History(AppName),
    /// Which parts of its version the bringer of a token is to send, by the
    /// hash that the token goes by: a [`Noted::Lacking`].
    Lacking([u8; 32]),
    /// To take a token, a part of a version, or word that all of them are
    /// there, as `oleaph_bft::Delivery` encodes it: a [`Noted::Taken`] or a
    /// [`Noted::Refused`].
    Delivery(Vec<u8>),
}

impl Publishing {
    /// Appends the question, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(PUBLISH);
        match self {
            Self::Publishers(None) => out.extend_from_slice(&[PUBLISHERS, NONE]),
            Self::Publishers(Some(id)) => {
                out.extend_from_slice(&[PUBLISHERS, SOME]);
                out.extend_from_slice(id.as_bytes());
            }
            Self::Turn(app) => {
                out.push(TURN);
                put_bytes(out, app.as_str().as_bytes())?;
            }
            Self::History(app) => {
                out.push(HISTORY);
                put_bytes(out, app.as_str().as_bytes())?;
            }
            Self::Lacking(pass) => {
                out.push(LACKING);
                out.extend_from_slice(pass);
            }
            Self::Delivery(delivery) => {
                out.push(DELIVERY);
                put_bytes(out, delivery)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Publishing::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            PUBLISHERS => Self::Publishers(maybe(reader, |reader| {
                Ok(PublisherId::new(reader.read()?))
            })?),
            TURN => Self::Turn(utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)?),
            HISTORY => Self::History(utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)?),
            LACKING => Self::Lacking(reader.read()?),
            DELIVERY => Self::Delivery(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The answer to a [`Publishing`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted {
    /// The publishers that were asked for, each by its number.
    Publishers(Vec<(PublisherId, Standing)>),
    /// How often the live version changed.
    Turn(u64),
    /// The changes that are told.
    History(History),
    /// The parts to send, and what to pack each over: `None` when no token
    /// of that hash is one that versions come by now.
    Lacking(Option<Vec<Lacked>>),
    /// It was taken. If it was the last of a version, that is in place.
    Taken,
    /// It was not taken, for this reason, and never is as things are.
    Refused(String),
    /// The shard heard the word of an app that was asked of, and takes requests
    /// under it.
    Heard,
}

impl Noted {
    /// Appends the answer, tagged.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(NOTED);
        match self {
            Self::Publishers(publishers) => {
                out.push(PUBLISHERS);
                put_count(out, publishers.len())?;
                for (id, standing) in publishers {
                    out.extend_from_slice(id.as_bytes());
                    standing.encode(out)?;
                }
            }
            Self::Turn(turn) => {
                out.push(TURN);
                out.extend_from_slice(&turn.to_le_bytes());
            }
            Self::History(history) => {
                out.push(HISTORY);
                put_bytes(out, history.to_string().as_bytes())?;
            }
            Self::Lacking(None) => out.extend_from_slice(&[LACKING, NONE]),
            Self::Lacking(Some(lacked)) => {
                out.extend_from_slice(&[LACKING, SOME]);
                put_count(out, lacked.len())?;
                for part in lacked {
                    part.encode(out);
                }
            }
            Self::Taken => out.push(TAKEN),
            Self::Heard => out.push(HEARD),
            Self::Refused(why) => {
                out.push(REFUSED);
                put_bytes(out, why.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Reads what [`Noted::encode`] wrote past its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            PUBLISHERS => Self::Publishers(read_all(reader, |reader| {
                let id = PublisherId::new(reader.read()?);
                Ok((id, Standing::decode(reader)?))
            })?),
            TURN => Self::Turn(reader.read()?),
            HISTORY => Self::History(utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)?),
            LACKING => Self::Lacking(maybe(reader, |reader| read_all(reader, Lacked::decode))?),
            TAKEN => Self::Taken,
            HEARD => Self::Heard,
            REFUSED => Self::Refused(utf8(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }

    /// Whether every member that is up to date says the same.
    #[cfg(feature = "bft")]
    pub(crate) const fn is_of_all(&self) -> bool {
        matches!(
            self,
            Self::Publishers(_) | Self::Turn(_) | Self::History(_) | Self::Heard
        )
    }
}

/// Reads what `read` reads, if a byte says that it is there.
fn maybe<T>(
    reader: &mut Reader<'_>,
    read: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Option<T>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => read(reader).map(Some),
        other => Err(DecodeError::Tag(other)),
    }
}
