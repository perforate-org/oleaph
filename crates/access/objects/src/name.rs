//! The names of buckets and of the objects in them.

use std::fmt;
use std::str::FromStr;

/// The fewest bytes a bucket's name holds.
const FEWEST_BUCKET: usize = 3;

/// The most bytes a bucket's name holds.
const MOST_BUCKET: usize = 63;

/// The most bytes an object's key holds.
pub const MOST_KEY: usize = 1024;

/// Why a name is not a bucket's or an object's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Misnamed {
    /// A bucket's name is shorter than 3 bytes or longer than 63, or
    /// holds a byte other than a lowercase letter, a digit, `.` or `-`,
    /// or does not start and end with a letter or a digit, or holds
    /// `..`, or reads as an IPv4 address.
    #[error("not a bucket's name")]
    Bucket,
    /// The name of a place holds something other than 1 to 63 lowercase
    /// letters, digits and `-`.
    #[error("not a place's name")]
    Place,
    /// An object's key is empty or longer than [`MOST_KEY`] bytes.
    #[error("not an object's key")]
    Key,
}

/// The name of a bucket, as S3 names one: 3 to 63 lowercase letters,
/// digits, `.` and `-`, starting and ending with a letter or a digit.
///
/// No name holds `/` or `_`, so a bucket's name ends where the next
/// part of a catalog key starts ([`crate::Catalog`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BucketName(String);

impl BucketName {
    /// The name's bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// The name read back from `bytes`, as [`BucketName::as_bytes`]
    /// gave them.
    pub(crate) fn of_bytes(bytes: &[u8]) -> Result<Self, Misnamed> {
        std::str::from_utf8(bytes)
            .map_err(|_| Misnamed::Bucket)?
            .parse()
    }
}

impl FromStr for BucketName {
    type Err = Misnamed;

    fn from_str(name: &str) -> Result<Self, Misnamed> {
        let bytes = name.as_bytes();
        let sized = (FEWEST_BUCKET..=MOST_BUCKET).contains(&bytes.len());
        let spelled = bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'));
        let ends = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
        if sized
            && spelled
            && ends(bytes.first())
            && ends(bytes.last())
            && !name.contains("..")
            && name.parse::<std::net::Ipv4Addr>().is_err()
        {
            Ok(Self(name.to_owned()))
        } else {
            Err(Misnamed::Bucket)
        }
    }
}

impl fmt::Display for BucketName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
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
        if spelled && (1..=MOST_BUCKET).contains(&name.len()) {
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
