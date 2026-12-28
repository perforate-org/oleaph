//! Calls that a daemon's program makes to an app, each of which runs once.
//!
//! A daemon does its work in turns, one for each event, and starts a turn
//! over when the machine that ran it stopped. So a call may be made again
//! long after it ran, and carries a [`DaemonCall`]: which daemon, which of
//! its turns, and which call of the turn. The shard of the call's first key
//! keeps the replies to a daemon's latest turn (`command::kept::heard`),
//! and answers from them.
//!
//! `specs/calls` models this.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::install::AppName;
use crate::error::{Error, Result};
use crate::outcome::Interpreted;

/// The name of a daemon, which tells it from others in its space.
///
/// ```
/// use oleaph_storage::DaemonName;
///
/// assert!("support-bot".parse::<DaemonName>().is_ok());
/// assert!("a}b".parse::<DaemonName>().is_err(), "a hash tag ends there");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DaemonName(Arc<str>);

/// A name that is not a [`DaemonName`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a daemon's name is 1 to 100 letters, digits, '-', '_' or '.', unlike {0:?}")]
pub struct BadDaemonName(String);

impl DaemonName {
    const LONGEST: usize = 100;

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Appends the name, length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, self.0.as_bytes()).map_err(Error::too_large)
    }

    /// Reads what [`DaemonName::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        name.parse().map_err(|_| DecodeError::Invalid)
    }
}

impl FromStr for DaemonName {
    type Err = BadDaemonName;

    fn from_str(name: &str) -> Result<Self, BadDaemonName> {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
        if (1..=Self::LONGEST).contains(&name.len()) && name.bytes().all(plain) {
            Ok(Self(name.into()))
        } else {
            Err(BadDaemonName(name.to_owned()))
        }
    }
}

impl fmt::Display for DaemonName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A turn of a daemon, of all the turns of all its births: later ones are
/// greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DaemonTurn {
    birth: u64,
    position: u64,
    since: u64,
}

impl DaemonTurn {
    /// The turn at `position` of the daemon that was made at `birth`, whose
    /// event the runner numbered `since` was the first to give the program: a
    /// turn that is given up leaves its position to another, which a later
    /// runner begins.
    #[must_use]
    pub const fn new(birth: u64, position: u64, since: u64) -> Self {
        Self {
            birth,
            position,
            since,
        }
    }

    /// Appends `birth u64 | position u64 | since u64`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        for part in [self.birth, self.position, self.since] {
            out.extend_from_slice(&part.to_le_bytes());
        }
    }

    /// Reads what [`DaemonTurn::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(reader.read()?, reader.read()?, reader.read()?))
    }
}

/// Which call of a turn: the same each time the turn starts over, and
/// unlike that of any other call of the turn.
pub(crate) type Place = [u8; 32];

/// Which call of a daemon's program: no other call has the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DaemonCall {
    daemon: DaemonName,
    turn: DaemonTurn,
    place: Place,
}

impl DaemonCall {
    /// The call of `daemon` that `place` tells from the others of `turn`.
    #[must_use]
    pub const fn new(daemon: DaemonName, turn: DaemonTurn, place: [u8; 32]) -> Self {
        Self {
            daemon,
            turn,
            place,
        }
    }

    /// The daemon whose program makes it.
    #[must_use]
    pub const fn daemon(&self) -> &DaemonName {
        &self.daemon
    }

    /// The turn it is made in.
    pub(crate) const fn turn(&self) -> DaemonTurn {
        self.turn
    }

    /// Which call of its turn it is.
    pub(crate) const fn place(&self) -> &Place {
        &self.place
    }

    /// Appends `daemon | turn | place [32]`, as [`DaemonName::encode`] and
    /// [`DaemonTurn::encode`] write the first two.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.daemon.encode(out)?;
        self.turn.encode(out);
        out.extend_from_slice(&self.place);
        Ok(())
    }

    /// Reads what [`DaemonCall::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            daemon: DaemonName::decode(reader)?,
            turn: DaemonTurn::decode(reader)?,
            place: reader.read()?,
        })
    }
}

/// That a daemon's call ran: which, of what app, and what it replied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Served {
    call: DaemonCall,
    app: AppName,
    reply: Interpreted,
}

impl Served {
    /// `call` of `app` replied `reply`.
    pub(crate) const fn new(call: DaemonCall, app: AppName, reply: Interpreted) -> Self {
        Self { call, app, reply }
    }

    /// Which call ran.
    pub(crate) const fn call(&self) -> &DaemonCall {
        &self.call
    }

    /// Which call ran, of what app, and what it replied.
    pub(crate) fn into_parts(self) -> (DaemonCall, AppName, Interpreted) {
        (self.call, self.app, self.reply)
    }

    /// Appends the call, the app and the reply, each as its own `encode`
    /// writes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.call.encode(out)?;
        self.app.encode(out)?;
        self.reply.encode(out).map_err(Error::too_large)
    }

    /// Reads what [`Served::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            call: DaemonCall::decode(reader)?,
            app: AppName::decode(reader)?,
            reply: Interpreted::decode(reader)?,
        })
    }
}
