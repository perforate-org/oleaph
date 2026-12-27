//! What brought a call to an app, when it is one a shard makes itself: a
//! message it delivers, or an answer it hands to the handler that awaits
//! it.
//!
//! Such a call runs once, however often it is made: the shard of its first
//! key notes, as it commits, that the message was taken, or takes the
//! outcall answered out of its outbox, and refuses it from then on.

use oleaph_codec::{DecodeError, Reader};

use super::OutcallId;
use super::message::{Delivery, Took};
use crate::error::Result;

/// What brought a call that runs once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cause {
    /// It delivers a message.
    Message(Delivery),
    /// It hands what this outcall came to to the handler that awaits it:
    /// the shard of its first key holds the outcall in its outbox.
    Answer(OutcallId),
}

impl Cause {
    /// Whether `other` is the same message, or the same outcall's answer: of
    /// calls of the same cause, one runs.
    pub(crate) fn is_of(self, other: Self) -> bool {
        match (self, other) {
            (Self::Message(one), Self::Message(another)) => one.id() == another.id(),
            (Self::Answer(one), Self::Answer(another)) => one == another,
            (Self::Message(_), Self::Answer(_)) | (Self::Answer(_), Self::Message(_)) => false,
        }
    }

    /// Appends `0` for none, `1 | delivery` for a message, or `2 | id` for
    /// an answer.
    pub(crate) fn put(cause: Option<Self>, out: &mut Vec<u8>) {
        match cause {
            None => out.push(NONE),
            Some(Self::Message(delivery)) => {
                out.push(MESSAGE);
                delivery.encode(out);
            }
            Some(Self::Answer(id)) => {
                out.push(ANSWER);
                id.encode(out);
            }
        }
    }

    /// Reads what [`Cause::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NONE => None,
            MESSAGE => Some(Self::Message(Delivery::decode(reader)?)),
            ANSWER => Some(Self::Answer(OutcallId::decode(reader)?)),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// That a call which runs once ran: what its first key's shard keeps, so
/// that no other of the same cause runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Once {
    /// It took a message.
    Message(Took),
    /// It handed on what this outcall came to, which awaits nothing more.
    Answer(OutcallId),
}

impl Once {
    /// What brought the call.
    pub(crate) const fn cause(&self) -> Cause {
        match self {
            Self::Message(took) => Cause::Message(took.delivery()),
            Self::Answer(id) => Cause::Answer(*id),
        }
    }

    /// Appends `0` for none, `1` and what was taken, as [`Took::encode`]
    /// says, or `2 | id`.
    pub(crate) fn put(ran: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        match ran {
            None => out.push(NONE),
            Some(Self::Message(took)) => {
                out.push(MESSAGE);
                took.encode(out)?;
            }
            Some(Self::Answer(id)) => {
                out.push(ANSWER);
                id.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Once::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NONE => None,
            MESSAGE => Some(Self::Message(Took::decode(reader)?)),
            ANSWER => Some(Self::Answer(OutcallId::decode(reader)?)),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The tag of no cause.
const NONE: u8 = 0;
/// The tag of a message.
const MESSAGE: u8 = 1;
/// The tag of an answer.
const ANSWER: u8 = 2;
