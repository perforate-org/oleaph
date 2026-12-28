//! How many people the two versions of an app failed.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Failing, Share};

/// How many people were failed while a version was on its way, each counted
/// once.
///
/// Its text form is `<new>/<old>`, with `+<shadow>` after it if the new one
/// failed any in the shadow, where nobody gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Tally {
    new: u32,
    old: u32,
    shadow: u32,
}

impl Tally {
    /// Of those `failing` counts.
    #[must_use]
    pub fn of(failing: &Failing) -> Self {
        let counts = failing.counts().into_iter();
        counts.fold(Self::default(), |all, (share, (new, old))| {
            let old = all.old.saturating_add(old);
            if share == Share::NOBODY {
                return Self {
                    old,
                    shadow: new,
                    ..all
                };
            }
            let new = all.new.saturating_add(new);
            Self { new, old, ..all }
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

    /// Those whom the new version alone would have failed: it was tried on
    /// their requests in the shadow.
    #[must_use]
    pub const fn in_shadow(self) -> u32 {
        self.shadow
    }

    /// Appends `new u32 | old u32 | shadow u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.new.to_le_bytes());
        out.extend_from_slice(&self.old.to_le_bytes());
        out.extend_from_slice(&self.shadow.to_le_bytes());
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
            shadow: reader.read()?,
        })
    }
}

/// The text counts nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `<new>/<old>` or `<new>/<old>+<shadow>`, how many people each version failed")]
#[non_exhaustive]
pub struct BadTally;

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.new, self.old)?;
        if self.shadow > 0 {
            write!(f, "+{}", self.shadow)?;
        }
        Ok(())
    }
}

impl FromStr for Tally {
    type Err = BadTally;

    fn from_str(text: &str) -> Result<Self, BadTally> {
        let (new, old) = text.split_once('/').ok_or(BadTally)?;
        let (old, shadow) = old.split_once('+').unwrap_or((old, "0"));
        let count = |part: &str| part.parse().map_err(|_| BadTally);
        Ok(Self {
            new: count(new)?,
            old: count(old)?,
            shadow: count(shadow)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tally_reads_as_it_is_written() {
        for (text, counts) in [
            ("0/0", (0, 0, 0)),
            ("3/12", (3, 12, 0)),
            ("0/1+2", (0, 1, 2)),
        ] {
            let tally: Tally = text.parse().unwrap();
            assert_eq!(tally.to_string(), text);
            assert_eq!(
                (tally.new_version(), tally.old_version(), tally.in_shadow()),
                counts
            );
            let mut out = Vec::new();
            tally.encode(&mut out);
            assert_eq!(Tally::decode(&mut Reader::new(&out)), Ok(tally));
        }
        for text in ["", "1", "1/", "/1", "1/2+", "1+2", "1/2+x"] {
            assert_eq!(text.parse::<Tally>(), Err(BadTally), "{text}");
        }
    }
}
