//! What curbs an app that spent more than its space lets it.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// What curbs an app that spent more than the limits its space sets
/// it, as the meta shard last judged from what the shards' leaders
/// reported.
///
/// Installing it is one command in the log, so every replica of a shard
/// refuses the app's calls from the same place on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Curb {
    /// Nothing: it keeps within them, the default.
    #[default]
    Free,
    /// Its area stores more than its space lets it: a call of it that
    /// writes is refused with [`Abort::Full`], one that only reads runs.
    ///
    /// [`Abort::Full`]: crate::Abort::Full
    Full,
    /// It burned the fuel its space gives it for the period: a call of
    /// it is refused with [`Abort::Exhausted`] until the next.
    ///
    /// [`Abort::Exhausted`]: crate::Abort::Exhausted
    Exhausted,
}

/// Text that names no [`Curb`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the curb is `free`, `full` or `exhausted`")]
pub struct BadCurb;

impl FromStr for Curb {
    type Err = BadCurb;

    fn from_str(name: &str) -> Result<Self, BadCurb> {
        match name {
            "free" => Ok(Self::Free),
            "full" => Ok(Self::Full),
            "exhausted" => Ok(Self::Exhausted),
            _ => Err(BadCurb),
        }
    }
}

/// `free`, `full` or `exhausted`.
impl fmt::Display for Curb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Free => "free",
            Self::Full => "full",
            Self::Exhausted => "exhausted",
        })
    }
}

/// The tag of [`Curb::Free`].
const FREE: u8 = 0;
/// The tag of [`Curb::Full`].
const FULL: u8 = 1;
/// The tag of [`Curb::Exhausted`].
const EXHAUSTED: u8 = 2;

impl Curb {
    /// Appends its tag.
    pub(in crate::command::install) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Free => FREE,
            Self::Full => FULL,
            Self::Exhausted => EXHAUSTED,
        });
    }

    /// Reads what [`Curb::encode`] wrote off the front of `reader`.
    pub(in crate::command::install) fn decode(
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            FREE => Ok(Self::Free),
            FULL => Ok(Self::Full),
            EXHAUSTED => Ok(Self::Exhausted),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
