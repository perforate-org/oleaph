//! The names of the buckets that a space keeps objects in.

use std::fmt;
use std::str::FromStr;

/// The fewest bytes a bucket's name holds.
const FEWEST: usize = 3;

/// The most bytes a bucket's name holds.
const MOST: usize = 63;

/// The name of a bucket, as S3 names one: 3 to 63 lowercase letters,
/// digits, `.` and `-`, starting and ending with a letter or a digit.
///
/// No name holds `/` or `_`, so a bucket's name ends where the next
/// part of the key of an object in it starts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BucketName(String);

impl BucketName {
    /// The name's bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// A name that is not a [`BucketName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a bucket's name")]
#[non_exhaustive]
pub struct BadBucketName;

impl FromStr for BucketName {
    type Err = BadBucketName;

    fn from_str(name: &str) -> Result<Self, BadBucketName> {
        let bytes = name.as_bytes();
        let sized = (FEWEST..=MOST).contains(&bytes.len());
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
            Err(BadBucketName)
        }
    }
}

impl fmt::Display for BucketName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_is_named_as_s3_names_one() {
        for good in ["abc", "my-notes.2026", "a1b", &"a".repeat(63)] {
            assert_eq!(
                good.parse::<BucketName>().map(|name| name.to_string()),
                Ok(good.to_owned())
            );
        }
        for bad in [
            "ab",
            &"a".repeat(64),
            "Notes",
            "my_notes",
            "-notes",
            "notes.",
            "my..notes",
            "192.168.1.1",
            "a/b",
        ] {
            assert!(bad.parse::<BucketName>().is_err(), "{bad}");
        }
    }
}
