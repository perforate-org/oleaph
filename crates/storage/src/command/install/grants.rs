//! The keys outside its own space an app may reach: what the operator
//! grants it.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::body::Access;
use crate::error::{Error, Result};

/// Something outside its own space an app may read, or read and write.
///
/// It is the keys that begin with a prefix, or the namespace's graph. Written
/// `read:<prefix>` or `write:<prefix>`, the prefix in UTF-8, and
/// `read-graph` or `write-graph`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Grant {
    opens: Opens,
    write: Writes,
}

/// What a grant opens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Opens {
    /// The keys that begin with a prefix.
    Keys(Vec<u8>),
    /// The graph, whole.
    Graph,
}

/// Whether a grant lets an app write what it opens, or only read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Writes {
    No,
    Yes,
}

/// Text that is not a [`Grant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a grant is read:<prefix> or write:<prefix>, such as read:users/, or read-graph or write-graph"
)]
pub struct BadGrant;

impl Grant {
    /// The keys that begin with `prefix`, which an app may reach as
    /// `access` says: read them, or write them too.
    #[must_use]
    pub(crate) const fn new(prefix: Vec<u8>, access: Access) -> Self {
        Self {
            opens: Opens::Keys(prefix),
            write: Writes::of(access),
        }
    }

    /// The graph, which an app may reach as `access` says.
    #[must_use]
    pub(crate) const fn graph(access: Access) -> Self {
        Self {
            opens: Opens::Graph,
            write: Writes::of(access),
        }
    }

    /// The prefix of the keys it opens, if it opens keys.
    fn prefix(&self) -> Option<&[u8]> {
        match &self.opens {
            Opens::Keys(prefix) => Some(prefix),
            Opens::Graph => None,
        }
    }

    /// Whether every key that begins with `prefix` is one of its keys.
    fn holds(&self, prefix: &[u8]) -> bool {
        self.prefix().is_some_and(|own| prefix.starts_with(own))
    }
}

impl Writes {
    const fn of(access: Access) -> Self {
        match access {
            Access::Write => Self::Yes,
            Access::Read => Self::No,
        }
    }

    const fn access(self) -> Access {
        match self {
            Self::Yes => Access::Write,
            Self::No => Access::Read,
        }
    }
}

/// How the grant to read the graph is written.
const READ_GRAPH: &str = "read-graph";
/// How the grant to read and write the graph is written.
const WRITE_GRAPH: &str = "write-graph";

impl FromStr for Grant {
    type Err = BadGrant;

    fn from_str(text: &str) -> Result<Self, BadGrant> {
        let (access, prefix) = match text.split_once(':') {
            Some(("read", prefix)) => (Access::Read, prefix),
            Some(("write", prefix)) => (Access::Write, prefix),
            None if text == READ_GRAPH => return Ok(Self::graph(Access::Read)),
            None if text == WRITE_GRAPH => return Ok(Self::graph(Access::Write)),
            _ => return Err(BadGrant),
        };
        Ok(Self::new(prefix.as_bytes().to_vec(), access))
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.opens, self.write) {
            (Opens::Keys(prefix), write) => {
                let access = match write {
                    Writes::Yes => "write",
                    Writes::No => "read",
                };
                write!(f, "{access}:{}", String::from_utf8_lossy(prefix))
            }
            (Opens::Graph, Writes::Yes) => f.write_str(WRITE_GRAPH),
            (Opens::Graph, Writes::No) => f.write_str(READ_GRAPH),
        }
    }
}

/// The grants of one app: none until the operator makes some.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Grants(Vec<Grant>);

/// The tag of a grant that lets an app only read keys.
const READ: u8 = 0;
/// The tag of a grant that lets an app write keys too.
const WRITE: u8 = 1;
/// The tag of a grant that lets an app only read the graph.
const READ_ALL: u8 = 2;
/// The tag of a grant that lets an app write the graph too.
const WRITE_ALL: u8 = 3;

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

    /// The prefixes of the keys it opens, in order.
    pub(crate) fn prefixes(&self) -> impl Iterator<Item = &[u8]> {
        self.0.iter().filter_map(Grant::prefix)
    }

    /// What a call may do in the graph, if anything: the most a grant lets
    /// it.
    pub(crate) fn graph(&self) -> Option<Access> {
        let of_graph = self.0.iter().filter(|grant| grant.opens == Opens::Graph);
        of_graph.map(|grant| grant.write).max().map(Writes::access)
    }

    /// Appends `count u32 | (tag u8 | prefix)*`, each prefix length
    /// prefixed, and none for a grant of the graph.
    ///
    /// # Errors
    ///
    /// When there are too many grants to count, or a prefix is too long.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for grant in &self.0 {
            out.push(match (&grant.opens, grant.write) {
                (Opens::Keys(_), Writes::No) => READ,
                (Opens::Keys(_), Writes::Yes) => WRITE,
                (Opens::Graph, Writes::No) => READ_ALL,
                (Opens::Graph, Writes::Yes) => WRITE_ALL,
            });
            if let Some(prefix) = grant.prefix() {
                put_bytes(out, prefix).map_err(Error::too_large)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Grants::encode`] wrote off the front of `reader`: the
    /// grants in order, each once.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut grants: Vec<Grant> = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let grant = match reader.read::<u8>()? {
                READ => Grant::new(reader.bytes()?.to_vec(), Access::Read),
                WRITE => Grant::new(reader.bytes()?.to_vec(), Access::Write),
                READ_ALL => Grant::graph(Access::Read),
                WRITE_ALL => Grant::graph(Access::Write),
                other => return Err(DecodeError::Tag(other)),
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
    use crate::command::body::Access;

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

    #[test]
    fn a_grant_of_the_graph_opens_no_key_and_round_trips() {
        for (text, access) in [
            ("read-graph", Access::Read),
            ("write-graph", Access::Write),
            ("read-graph write-graph", Access::Write),
        ] {
            let grants: Grants = text.parse().unwrap();
            assert_eq!(grants.to_string(), text);
            assert_eq!(grants.graph(), Some(access), "{text}");
            assert!(!grants.admits(b"", Access::Read));
            assert_eq!(grants.prefixes().count(), 0);
            let mut out = Vec::new();
            grants.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(Grants::decode(&mut reader), Ok(grants));
            assert!(reader.finish().is_ok());
        }
        let keys: Grants = "write:graph".parse().unwrap();
        assert_eq!(keys.graph(), None, "keys of that prefix");
        assert!("graph".parse::<Grant>().is_err());
    }
}
