//! Who installs the apps of a crash fault tolerant space from outside
//! the cluster.
//!
//! The operator lists the controllers of a space, by the keys they
//! join the cluster with as clients. A controller says which apps the
//! space runs, what those reach of its keys and who else writes them;
//! what guards the machines that run them, such as the fuel a call may
//! burn or where an app may call out to, stays the operator's. A client
//! that is no controller changes neither, whatever it may read or write.
//!
//! The meta shard records them apart from the space:
//!
//! ```text
//! controllers/<id u32 BE>  the keys, as text, one after another
//! ```
//!
//! A Byzantine fault tolerant space's controllers are those its
//! charter names.

use std::fmt;
use std::io;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_crypto::{ResistantKey, VerifyingKey};
use oleaph_shard::SpaceId;
use oleaph_storage::Install;

use crate::Result;
use crate::space::{Space, SpaceName};

/// The prefix of every space's controllers' key.
const CONTROLLERS: &[u8] = b"controllers/";
/// How no controllers read.
const NONE: &str = "none";

/// The controllers of a space, by the keys they join the cluster with.
///
/// Its text form is the keys, one after another, or `none`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Controllers(Vec<ResistantKey>);

impl Controllers {
    /// No one but the operator.
    pub const NONE: Self = Self(Vec::new());

    /// Whether `key` is one's.
    #[must_use]
    pub fn lists(&self, key: &VerifyingKey) -> bool {
        self.0.iter().any(|listed| listed.key() == key)
    }
}

/// The text names no controllers: a word of it is no key, or one
/// that a quantum computer breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the keys of controllers")]
#[non_exhaustive]
pub struct BadControllers;

impl FromStr for Controllers {
    type Err = BadControllers;

    fn from_str(text: &str) -> std::result::Result<Self, BadControllers> {
        if text == NONE {
            return Ok(Self::NONE);
        }
        let keys: Vec<ResistantKey> = text
            .split_whitespace()
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| BadControllers)?;
        if keys.is_empty() {
            return Err(BadControllers);
        }
        Ok(Self(keys))
    }
}

impl fmt::Display for Controllers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((first, rest)) = self.0.split_first() else {
            return f.write_str(NONE);
        };
        write!(f, "{first}")?;
        rest.iter().try_for_each(|key| write!(f, " {key}"))
    }
}

/// Who has a space install something.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Installer<'key> {
    /// The operator, at a node.
    Operator,
    /// Whoever joined the cluster as a client with this key.
    Client(&'key VerifyingKey),
}

/// Whether an installer may have a space install something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leave {
    /// It may.
    Given,
    /// It is no controller of the space.
    Uncontrolled,
    /// That is the operator's to say.
    Reserved,
}

impl Installer<'_> {
    /// Whether it says which apps `space` runs, by the controllers `txn`
    /// reads.
    pub(crate) fn controls(self, txn: &mut impl Transaction, space: SpaceId) -> Result<bool> {
        match self {
            Self::Operator => Ok(true),
            Self::Client(key) => Ok(read(txn, space)?.lists(key)),
        }
    }

    /// Whether it may have `space` install `install`, by the
    /// controllers `txn` reads.
    pub(crate) fn leave(
        self,
        txn: &mut impl Transaction,
        space: SpaceId,
        install: &Install,
    ) -> Result<Leave> {
        if matches!(self, Self::Operator) {
            return Ok(Leave::Given);
        }
        if !self.controls(txn, space)? {
            return Ok(Leave::Uncontrolled);
        }
        // The rest guards the machines.
        let controls = matches!(
            install,
            Install::App { .. }
                | Install::Trial { .. }
                | Install::Switch { .. }
                | Install::Removal(_)
                | Install::Grants { .. }
                | Install::Config { .. }
                | Install::Pause { .. }
                | Install::Reads { .. }
                | Install::Writers(_)
        );
        Ok(if controls {
            Leave::Given
        } else {
            Leave::Reserved
        })
    }
}

/// Records `controllers` as those of `space` in `txn`.
pub(crate) fn record(txn: &mut impl Transaction, space: SpaceId, controllers: &Controllers) {
    let key = controllers_key(space);
    if *controllers == Controllers::NONE {
        txn.delete(key);
    } else {
        txn.put(key, controllers.to_string());
    }
}

/// The controllers `txn` reads of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId) -> Result<Controllers> {
    let Some(record) = txn.get(&controllers_key(space))? else {
        return Ok(Controllers::NONE);
    };
    let controllers = std::str::from_utf8(&record)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)?;
    Ok(controllers)
}

/// The key of the controllers of the space `space`.
fn controllers_key(space: SpaceId) -> Vec<u8> {
    [CONTROLLERS, &space.get().to_be_bytes()].concat()
}

/// What [`control`](crate::control) or [`controllers`](crate::controllers) found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Controlling {
    /// These are the space's controllers from now on.
    Controlled(Space, Controllers),
    /// A Byzantine fault tolerant space's controllers are those its
    /// charter names. Nothing changed.
    Chartered(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

const CONTROLLED: u8 = 1;
const CHARTERED: u8 = 2;
const UNKNOWN: u8 = 3;

impl Controlling {
    /// Appends
    ///
    /// ```text
    /// 1 controlled bytes(space) bytes(controllers) | 2 chartered bytes(space)
    /// 3 unknown bytes(name)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Controlled(space, controllers) => {
                out.push(CONTROLLED);
                space.put(out)?;
                put_bytes(out, controllers.to_string().as_bytes())
            }
            Self::Chartered(space) => {
                out.push(CHARTERED);
                space.put(out)
            }
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                put_bytes(out, name.as_str().as_bytes())
            }
        }
    }

    /// Reads what [`Controlling::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            CONTROLLED => {
                let space = Space::decode(reader.bytes()?)?;
                Self::Controlled(space, super::spelled(reader.bytes()?)?)
            }
            CHARTERED => Self::Chartered(Space::decode(reader.bytes()?)?),
            UNKNOWN => Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
mod tests;
