//! How many people the two versions of an app failed.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::Failing;

/// How many people were failed while a version was on its way, each counted
/// once.
///
/// Its text form is `<new>/<old>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Tally {
    new: u32,
    old: u32,
}

impl Tally {
    /// Of those `failing` counts.
    #[must_use]
    pub fn of(failing: &Failing) -> Self {
        let counts = failing.counts().into_values();
        counts.fold(Self::default(), |all, (new, old)| Self {
            new: all.new.saturating_add(new),
            old: all.old.saturating_add(old),
        })
    }

    /// Those who got the new version.
    #[must_use]
    pub const fn new_version(self) -> u32 {
        self.new
    }

    /// Those who got the version before.
    #[must_use]
    pub const fn old_version(self) -> u32 {
        self.old
    }

    /// Appends `new u32 | old u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.new.to_le_bytes());
        out.extend_from_slice(&self.old.to_le_bytes());
    }

    /// Reads what [`Tally::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            new: reader.read()?,
            old: reader.read()?,
        })
    }
}

/// The text counts nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `<new>/<old>`, how many people each version failed")]
#[non_exhaustive]
pub struct BadTally;

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.new, self.old)
    }
}

impl FromStr for Tally {
    type Err = BadTally;

    fn from_str(text: &str) -> Result<Self, BadTally> {
        let (new, old) = text.split_once('/').ok_or(BadTally)?;
        Ok(Self {
            new: new.parse().map_err(|_| BadTally)?,
            old: old.parse().map_err(|_| BadTally)?,
        })
    }
}
