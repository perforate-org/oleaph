//! The keys outside its own space an app may reach: what the operator
//! grants it.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::card::Access;
use crate::error::{Error, Result};

/// The keys that begin with a prefix, which an app may read, or read and
/// write. Written `read:<prefix>` or `write:<prefix>`, the prefix in
/// UTF-8.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Grant {
    prefix: Vec<u8>,
    write: Writes,
}

/// Whether a grant lets an app write its keys, or only read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Writes {
    No,
    Yes,
}

/// Text that is not a [`Grant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a grant is read:<prefix> or write:<prefix>, such as read:users/")]
pub struct BadGrant;

impl Grant {
    /// The keys that begin with `prefix`, which an app may reach as
    /// `access` says: read them, or write them too.
    #[must_use]
    pub const fn new(prefix: Vec<u8>, access: Access) -> Self {
        let write = match access {
            Access::Write => Writes::Yes,
            Access::Read => Writes::No,
        };
        Self { prefix, write }
    }

    /// Whether every key that begins with `prefix` is one of its keys.
    fn holds(&self, prefix: &[u8]) -> bool {
        prefix.starts_with(&self.prefix)
    }
}

impl FromStr for Grant {
    type Err = BadGrant;

    fn from_str(text: &str) -> Result<Self, BadGrant> {
        let (access, prefix) = match text.split_once(':') {
            Some(("read", prefix)) => (Access::Read, prefix),
            Some(("write", prefix)) => (Access::Write, prefix),
            _ => return Err(BadGrant),
        };
        Ok(Self::new(prefix.as_bytes().to_vec(), access))
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let access = match self.write {
            Writes::Yes => "write",
            Writes::No => "read",
        };
        write!(f, "{access}:{}", String::from_utf8_lossy(&self.prefix))
    }
}

/// The grants of one app: none until the operator makes some.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Grants(Vec<Grant>);

/// The tag of a grant that lets an app only read.
const READ: u8 = 0;
/// The tag of a grant that lets an app write too.
const WRITE: u8 = 1;

impl Grants {
    /// No grant at all.
    pub const NONE: Self = Self(Vec::new());

    /// The grants `grants` names, in order, each once.
    #[must_use]
    pub(crate) fn new(grants: impl IntoIterator<Item = Grant>) -> Self {
        let mut grants: Vec<Grant> = grants.into_iter().collect();
        grants.sort();
        grants.dedup();
        Self(grants)
    }

    /// Whether a call may reach every key that begins with `prefix` as
    /// `access` says: whether one grant holds them all and lets it.
    #[must_use]
    pub(crate) fn admits(&self, prefix: &[u8], access: Access) -> bool {
        self.0.iter().any(|grant| {
            grant.holds(prefix) && (access == Access::Read || grant.write == Writes::Yes)
        })
    }

    /// Its bytes, `count u32 | (tag u8 | prefix)*`: what a record of
    /// them holds.
    ///
    /// # Errors
    ///
    /// When there are too many grants to count, or a prefix is too long.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    /// The grants `bytes` hold, as [`Grants::to_bytes`] wrote them.
    ///
    /// # Errors
    ///
    /// When they do not decode, or bytes are left over.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let grants = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(grants)
    }

    /// Appends `count u32 | (tag u8 | prefix)*`, each prefix length
    /// prefixed.
    ///
    /// # Errors
    ///
    /// When there are too many grants to count, or a prefix is too long.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for grant in &self.0 {
            out.push(match grant.write {
                Writes::No => READ,
                Writes::Yes => WRITE,
            });
            put_bytes(out, &grant.prefix).map_err(Error::too_large)?;
        }
        Ok(())
    }

    /// Reads what [`Grants::encode`] wrote off the front of `reader`: the
    /// grants in order, each once.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut grants: Vec<Grant> = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let write = match reader.read::<u8>()? {
                READ => Writes::No,
                WRITE => Writes::Yes,
                other => return Err(DecodeError::Tag(other)),
            };
            let grant = Grant {
                prefix: reader.bytes()?.to_vec(),
                write,
            };
            if grants.last().is_some_and(|last| *last >= grant) {
                return Err(DecodeError::Invalid);
            }
            grants.push(grant);
        }
        Ok(Self(grants))
    }
}

/// Grants written as [`Grant`]s are, apart by whitespace, in any order:
/// none for nothing at all.
impl FromStr for Grants {
    type Err = BadGrant;

    fn from_str(text: &str) -> Result<Self, BadGrant> {
        text.split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<Grant>, BadGrant>>()
            .map(Self::new)
    }
}

/// Each grant as it is written, apart by spaces, in order: nothing when
/// there are none.
impl fmt::Display for Grants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, grant) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{grant}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Grant, Grants};
    use crate::command::card::Access;

    #[test]
    fn grants_read_and_write_what_they_hold_and_round_trip() {
        let users: Grant = "read:users/".parse().unwrap();
        let orders: Grant = "write:orders/".parse().unwrap();
        assert_eq!(users.to_string(), "read:users/");
        assert_eq!(orders, Grant::new(b"orders/".to_vec(), Access::Write));
        assert_eq!(users, Grant::new(b"users/".to_vec(), Access::Read));
        assert!("all:x".parse::<Grant>().is_err() && "users/".parse::<Grant>().is_err());
        let grants = Grants::new([orders, users.clone(), users]);
        assert_eq!(grants.0.len(), 2, "each once");
        assert!(grants.admits(b"users/42/", Access::Read));
        assert!(!grants.admits(b"users/42/", Access::Write), "read only");
        assert!(grants.admits(b"orders/7", Access::Write));
        assert!(grants.admits(b"orders/7", Access::Write));
        assert!(
            !grants.admits(b"users", Access::Read),
            "shorter than the prefix"
        );
        assert!(!grants.admits(b"other/", Access::Read));
        assert_eq!(grants.to_string(), "write:orders/ read:users/");
        assert_eq!(Grants::NONE.to_string(), "");
        assert_eq!("write:orders/  read:users/".parse(), Ok(grants.clone()));
        assert_eq!("".parse(), Ok(Grants::NONE));
        assert!("read:a b".parse::<Grants>().is_err());
        let mut out = Vec::new();
        grants.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Grants::decode(&mut reader), Ok(grants.clone()));
        assert!(reader.finish().is_ok());
        assert_eq!(
            Grants::from_bytes(&grants.to_bytes().unwrap()),
            Ok(grants.clone())
        );
        assert!(
            Grants::from_bytes(&[out.as_slice(), &[0]].concat()).is_err(),
            "left over"
        );
        let mut one = Vec::new();
        Grants::new(["read:a".parse().unwrap()])
            .encode(&mut one)
            .unwrap();
        let entry = one.split_at(4).1;
        let twice = [&2_u32.to_le_bytes()[..], entry, entry].concat();
        assert_eq!(
            Grants::decode(&mut Reader::new(&twice)),
            Err(DecodeError::Invalid),
            "out of order"
        );
        let mut bad = out.clone();
        if let Some(tag) = bad.get_mut(4) {
            *tag = 9;
        }
        assert_eq!(
            Grants::decode(&mut Reader::new(&bad)),
            Err(DecodeError::Tag(9))
        );
    }
}
