//! The catalog of Oleaph Storage: how its buckets are named, and what a value
//! in it charges an app.
//!
//! It lies under [`OBJECTS`], outside every app's area, but an object in a
//! bucket an app made counts against that app's stores limit: its entry, at
//! `objects/<bucket>/k/<key>`, begins with a [`Charge`] that names the app and
//! the bytes the object holds, which the shard counts as it counts the keys of
//! the app's area. Only the entries of objects charge; any other value is what
//! it is.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{Reader, put_bytes};

use crate::command::install::AppName;

/// Where the values that may charge an app lie: the catalog of Oleaph
/// Storage.
pub const OBJECTS: &[u8] = b"objects/";

/// What comes between a bucket's name and an object's key in the key of
/// the object's entry, `objects/<bucket>/k/<key>`.
pub const ENTRIES: &[u8] = b"/k/";

/// The first byte of a value that begins with a charge.
const TAG: u8 = 0xC0;

/// The bytes a value charges an app: those of the object it records,
/// not its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charge {
    app: AppName,
    bytes: u64,
}

impl Charge {
    /// `bytes` charged to `app`.
    #[must_use]
    pub const fn new(app: AppName, bytes: u64) -> Self {
        Self { app, bytes }
    }

    /// The app it charges.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The bytes it charges.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Appends `tag u8 | app | bytes u64`, to go before the rest of a
    /// value.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(TAG);
        // An app's name is a short label, so it always fits.
        let _fits = put_bytes(out, self.app.as_str().as_bytes());
        out.extend_from_slice(&self.bytes.to_le_bytes());
    }

    /// The charge `value` begins with, if it begins with one, and the
    /// rest of it: all of it when it begins with none.
    #[must_use]
    pub fn split(value: &[u8]) -> (Option<Self>, &[u8]) {
        let read = || {
            let mut reader = Reader::new(value);
            if reader.read::<u8>().ok()? != TAG {
                return None;
            }
            let app = std::str::from_utf8(reader.bytes().ok()?)
                .ok()?
                .parse()
                .ok()?;
            let bytes = reader.read::<u64>().ok()?;
            let rest = value.get(value.len().checked_sub(reader.remaining())?..)?;
            Some((Self { app, bytes }, rest))
        };
        match read() {
            Some((charge, rest)) => (Some(charge), rest),
            None => (None, value),
        }
    }

    /// What `value`, the newest of `key`, charges: none unless `key` is
    /// an object's entry. A bucket's name holds no `/`.
    pub(crate) fn of(key: &[u8], value: &[u8]) -> Option<Self> {
        let named = key.strip_prefix(OBJECTS)?;
        let slash = named.iter().position(|byte| *byte == b'/')?;
        let rest = named.get(slash..)?;
        if rest.starts_with(ENTRIES) {
            Self::split(value).0
        } else {
            None
        }
    }
}

/// The fewest bytes a bucket's name holds.
const SHORTEST: usize = 3;

/// The most bytes a bucket's name holds.
const LONGEST: usize = 63;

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
        let sized = (SHORTEST..=LONGEST).contains(&bytes.len());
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
    use super::{Charge, ENTRIES, OBJECTS};

    #[test]
    fn a_charge_goes_before_the_rest_of_a_value_under_objects() {
        let charge = Charge::new("notes".parse().unwrap(), 5);
        let mut value = Vec::new();
        charge.encode(&mut value);
        value.extend_from_slice(b"entry");
        assert_eq!(Charge::split(&value), (Some(charge.clone()), &b"entry"[..]));
        let key = [OBJECTS, b"notes", ENTRIES, b"a"].concat();
        assert_eq!(Charge::of(&key, &value), Some(charge));
        assert_eq!(Charge::of(b"users/1", &value), None, "outside the catalog");
        let upload = [OBJECTS, b"notes/u/k/a"].concat();
        assert_eq!(Charge::of(&upload, &value), None, "not an object's entry");
        let bucket = [OBJECTS, b"_/notes"].concat();
        assert_eq!(Charge::of(&bucket, &value), None, "a bucket's record");
        assert_eq!(Charge::split(b"\x01entry"), (None, &b"\x01entry"[..]));
        let short = &value[..4];
        assert_eq!(Charge::split(short), (None, short), "cut short");
    }
}
