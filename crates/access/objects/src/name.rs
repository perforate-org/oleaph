//! The names of objects, and of the places that buckets are copied to.

use std::fmt;
use std::str::FromStr;

/// The most bytes a place's name holds.
const MOST_PLACE: usize = 63;

/// The most bytes an object's key holds.
pub const MOST_KEY: usize = 1024;

/// Why a name is not a place's or an object's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Misnamed {
    /// The name of a place holds something other than 1 to 63 lowercase
    /// letters, digits and `-`.
    #[error("not a place's name")]
    Place,
    /// An object's key is empty or longer than [`MOST_KEY`] bytes.
    #[error("not an object's key")]
    Key,
}

/// The name of a place that buckets are copied to: 1 to 63 lowercase letters,
/// digits and `-`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlaceName(String);

impl PlaceName {
    /// The name's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PlaceName {
    type Err = Misnamed;

    fn from_str(name: &str) -> Result<Self, Misnamed> {
        let spelled = name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        if spelled && (1..=MOST_PLACE).contains(&name.len()) {
            Ok(Self(name.to_owned()))
        } else {
            Err(Misnamed::Place)
        }
    }
}

impl fmt::Display for PlaceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The key of an object in its bucket: 1 to [`MOST_KEY`] bytes of
/// UTF-8, `/` among them as any other character.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectKey(String);

impl ObjectKey {
    /// The key's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key read back from `bytes`, as its text's bytes.
    pub(crate) fn of_bytes(bytes: &[u8]) -> Result<Self, Misnamed> {
        std::str::from_utf8(bytes)
            .map_err(|_| Misnamed::Key)?
            .parse()
    }
}

impl FromStr for ObjectKey {
    type Err = Misnamed;

    fn from_str(key: &str) -> Result<Self, Misnamed> {
        if (1..=MOST_KEY).contains(&key.len()) {
            Ok(Self(key.to_owned()))
        } else {
            Err(Misnamed::Key)
        }
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
