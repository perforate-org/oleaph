//! The daemons of other spaces that a space lets call its apps.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;

use crate::error::{Error, Result};

mod name;

pub use self::name::{BadDaemonName, DaemonName};

/// The daemons that may call a space's apps, each by its name and the
/// principal it signs as: none until a controller names some.
///
/// Written `<daemon>=<principal>`, separated by spaces, or `none`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Daemons(BTreeMap<DaemonName, Principal>);

/// Text that names no [`Daemons`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "daemons are written <name>=<principal>, each name once and {MOST} at most, \
     separated by spaces, or none",
    MOST = Daemons::MOST
)]
pub struct BadDaemons;

impl Daemons {
    /// No daemon at all.
    pub const NONE: Self = Self(BTreeMap::new());

    /// How many a space may let in: each shard keeps the replies to the
    /// latest turn of every one.
    pub const MOST: usize = 64;

    /// Whom the daemon called `name` signs as, if it is one of them.
    #[must_use]
    pub fn principal(&self, name: &DaemonName) -> Option<Principal> {
        self.0.get(name).copied()
    }

    /// Their names, in order.
    pub(crate) fn names(&self) -> impl Iterator<Item = &DaemonName> {
        self.0.keys()
    }

    /// The names of those that sign as `sender`.
    pub fn signing_as(&self, sender: Principal) -> impl Iterator<Item = &DaemonName> {
        let its = self.0.iter().filter(move |(_, by)| **by == sender);
        its.map(|(name, _)| name)
    }

    /// Appends `count u32 | (name | principal)*`, in name order, both length
    /// prefixed.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (name, principal) in &self.0 {
            name.encode(out)?;
            put_bytes(out, principal.as_bytes()).map_err(Error::too_large)?;
        }
        Ok(())
    }

    /// Reads what [`Daemons::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut daemons = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let name = DaemonName::decode(reader)?;
            let principal = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
            let last = daemons.keys().next_back();
            if last.is_some_and(|last| *last >= name) || daemons.len() >= Self::MOST {
                return Err(DecodeError::Invalid);
            }
            let _new = daemons.insert(name, principal);
        }
        Ok(Self(daemons))
    }
}

impl fmt::Display for Daemons {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let listed = self.0.iter();
        let listed: Vec<String> = listed.map(|(name, by)| format!("{name}={by}")).collect();
        f.write_str(&listed.join(" "))
    }
}

impl FromStr for Daemons {
    type Err = BadDaemons;

    fn from_str(text: &str) -> Result<Self, BadDaemons> {
        if text.trim() == "none" {
            return Ok(Self::NONE);
        }
        let mut daemons = BTreeMap::new();
        for daemon in text.split_whitespace() {
            let (name, principal) = daemon.split_once('=').ok_or(BadDaemons)?;
            let name = name.parse().map_err(|_| BadDaemons)?;
            let principal = principal.parse().map_err(|_| BadDaemons)?;
            if daemons.insert(name, principal).is_some() {
                return Err(BadDaemons);
            }
        }
        if (1..=Self::MOST).contains(&daemons.len()) {
            Ok(Self(daemons))
        } else {
            Err(BadDaemons)
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::Principal;

    use super::{BadDaemons, Daemons};

    fn principal(byte: u8) -> Principal {
        Principal::from_bytes(&[byte; 29]).unwrap()
    }

    fn named(names: impl IntoIterator<Item = (String, u8)>) -> String {
        let listed = names.into_iter();
        let listed: Vec<_> = listed
            .map(|(name, byte)| format!("{name}={}", principal(byte)))
            .collect();
        listed.join(" ")
    }

    fn decoded(bytes: &[u8]) -> Result<Daemons, DecodeError> {
        let mut reader = Reader::new(bytes);
        let daemons = Daemons::decode(&mut reader)?;
        reader.finish().map(|()| daemons)
    }

    #[test]
    fn daemons_are_a_list_or_none() {
        let listed: Daemons = named([("b".to_owned(), 2), ("a".to_owned(), 1)])
            .parse()
            .unwrap();
        let sorted = named([("a".to_owned(), 1), ("b".to_owned(), 2)]);
        assert_eq!(listed.to_string(), sorted);
        assert_eq!(listed.principal(&"a".parse().unwrap()), Some(principal(1)));
        assert_eq!(listed.principal(&"c".parse().unwrap()), None);
        let signing = |byte| {
            listed
                .signing_as(principal(byte))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!([1, 3].map(signing), [vec!["a".parse().unwrap()], vec![]]);
        assert_eq!("none".parse(), Ok(Daemons::NONE));
        assert_eq!(Daemons::NONE.to_string(), "none");
        let twice = named([("a".to_owned(), 1), ("a".to_owned(), 2)]);
        for bad in ["", "a", "a=b", "none a", twice.as_str()] {
            assert_eq!(bad.parse::<Daemons>(), Err(BadDaemons), "{bad:?}");
        }
    }

    //= docs/daemons.md#apps-of-a-bft-space
    //# replaces the whole list, of 64 at most
    #[test]
    fn a_space_lets_in_so_many() {
        let many = |count| named((0..count).map(|nth| (format!("bot{nth:03}"), 1)));
        let most: Daemons = many(Daemons::MOST).parse().unwrap();
        let mut out = Vec::new();
        most.encode(&mut out).unwrap();
        assert_eq!(decoded(&out), Ok(most));
        assert_eq!(many(65).parse::<Daemons>(), Err(BadDaemons));
    }

    #[test]
    fn daemons_round_trip_in_order_only() {
        let one: Daemons = named([("a".to_owned(), 1)]).parse().unwrap();
        let mut out = Vec::new();
        one.encode(&mut out).unwrap();
        let twice = [&2_u32.to_le_bytes(), &out[4..], &out[4..]].concat();
        assert_eq!(decoded(&out), Ok(one));
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid));
    }
}
