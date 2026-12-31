//! What brought a call to an app, when it is to run once: a message that a
//! shard delivers, an answer it hands to the handler that awaits it, or the
//! work of a daemon, whose program makes the call.
//!
//! Such a call runs once, however often it is made: the shard of its first
//! key notes, as it commits, that the message was taken or what the
//! daemon's call was replied, or takes the outcall answered out of its
//! outbox, and does not run it from then on.

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::Id as _;

use super::OutcallId;
use super::daemon::{DaemonCall, Served};
use super::message::{Delivery, Took};
use crate::command::app::AppName;
use crate::error::Result;
use crate::outcome::Interpreted;

/// What brought a call that runs once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cause {
    /// It delivers a message.
    Message(Delivery),
    /// It hands what this outcall came to to the handler that awaits it:
    /// the shard of its first key holds the outcall in its outbox.
    Answer(OutcallId),
    /// The program of a daemon makes it.
    Daemon(DaemonCall),
}

impl Cause {
    /// Whether `other` is the same message, the same outcall's answer or the
    /// same call of a daemon: of calls of the same cause, one runs.
    pub(crate) fn is_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Message(one), Self::Message(another)) => one.id() == another.id(),
            (Self::Answer(one), Self::Answer(another)) => one == another,
            (Self::Daemon(one), Self::Daemon(another)) => one == another,
            (Self::Message(_) | Self::Answer(_) | Self::Daemon(_), _) => false,
        }
    }

    /// That the call of `app` whose first key is `home` ran for it, and replied
    /// `reply`: `None` of a daemon's that is of no app.
    pub(crate) fn once(
        &self,
        (app, home): (Option<&AppName>, impl FnOnce() -> Vec<u8>),
        reply: &Interpreted,
    ) -> Option<Once> {
        Some(match self {
            Self::Message(delivery) => Once::Message(Took::new(*delivery, home(), reply.clone())),
            Self::Answer(id) => Once::Answer(*id),
            Self::Daemon(call) => {
                Once::Daemon(Served::new(call.clone(), app?.clone(), reply.clone()))
            }
        })
    }

    /// Appends `0` for none, `1 | delivery` for a message, `2 | id` for an
    /// answer, or `3 | call` for a daemon's.
    pub(crate) fn put(cause: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        match cause {
            None => out.push(NONE),
            Some(Self::Message(delivery)) => {
                out.push(MESSAGE);
                delivery.encode(out);
            }
            Some(Self::Answer(id)) => {
                out.push(ANSWER);
                out.extend_from_slice(id.key().as_ref());
            }
            Some(Self::Daemon(call)) => {
                out.push(DAEMON);
                call.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Cause::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NONE => None,
            MESSAGE => Some(Self::Message(Delivery::decode(reader)?)),
            ANSWER => Some(Self::Answer(OutcallId::from(
                reader.read::<[u8; OutcallId::LEN]>()?,
            ))),
            DAEMON => Some(Self::Daemon(DaemonCall::decode(reader)?)),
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
    /// A daemon's call was replied.
    Daemon(Served),
}

impl Once {
    /// What brought the call.
    pub(crate) fn cause(&self) -> Cause {
        match self {
            Self::Message(took) => Cause::Message(took.delivery()),
            Self::Answer(id) => Cause::Answer(*id),
            Self::Daemon(served) => Cause::Daemon(served.call().clone()),
        }
    }

    /// Appends `0` for none, `1` and what was taken, as [`Took::encode`]
    /// says, `2 | id`, or `3` and what was replied, as [`Served::encode`]
    /// says.
    pub(crate) fn put(ran: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        match ran {
            None => out.push(NONE),
            Some(Self::Message(took)) => {
                out.push(MESSAGE);
                took.encode(out)?;
            }
            Some(Self::Answer(id)) => {
                out.push(ANSWER);
                out.extend_from_slice(id.key().as_ref());
            }
            Some(Self::Daemon(served)) => {
                out.push(DAEMON);
                served.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Once::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NONE => None,
            MESSAGE => Some(Self::Message(Took::decode(reader)?)),
            ANSWER => Some(Self::Answer(OutcallId::from(
                reader.read::<[u8; OutcallId::LEN]>()?,
            ))),
            DAEMON => Some(Self::Daemon(Served::decode(reader)?)),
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
/// The tag of a daemon's call.
const DAEMON: u8 = 3;
