//! The door for Redis clients: `--redis`, `--redis-cluster` and `--redis-db`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::num::NonZeroU32;

use oleaph_meta::SpaceName;

use crate::args::{UsageError, addr, read};

/// How a node serves the default space to Redis clients.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Redis {
    /// As one Redis server, at this address: it forwards what other nodes
    /// lead. Its clients reach the default space as database 0, and
    /// these by the numbers they select.
    Alone(SocketAddr, Numbered),
    /// As a node of a Redis Cluster, at this address: it sends a client to
    /// the node that leads a key's shard.
    Cluster(SocketAddr),
}

impl Redis {
    /// Where it serves them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        match *self {
            Self::Alone(addr, _) | Self::Cluster(addr) => addr,
        }
    }
}

/// The spaces Redis clients reach by the number of the database they
/// select, each from 1 on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Numbered(BTreeMap<NonZeroU32, SpaceName>);

impl Numbered {
    /// Each number and the space it names, in order.
    pub fn iter(&self) -> impl Iterator<Item = (NonZeroU32, &SpaceName)> {
        self.0.iter().map(|(number, name)| (*number, name))
    }

    /// Takes `<n>=<name>`, a number none named before.
    fn take(&mut self, text: &str) -> Option<()> {
        let (number, name) = text.split_once('=')?;
        let (number, name) = (number.parse().ok()?, name.parse().ok()?);
        match self.0.insert(number, name) {
            None => Some(()),
            Some(_) => None,
        }
    }
}

/// What a node is told of its Redis door.
#[derive(Debug, Default)]
pub(in crate::args) struct Databases {
    door: Option<Redis>,
    /// Those by number, which only a server that stands alone takes.
    numbered: Numbered,
}

impl Databases {
    /// Notes the `value` of `option`, `--redis`, `--redis-cluster` or
    /// `--redis-db`.
    pub(in crate::args) fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--redis" => {
                let at = read("--redis", &value("--redis")?, addr)?;
                self.door = Some(Redis::Alone(at, Numbered::default()));
            }
            "--redis-cluster" => {
                let at = value("--redis-cluster")?;
                self.door = Some(Redis::Cluster(read("--redis-cluster", &at, addr)?));
            }
            "--redis-db" => {
                let text = value("--redis-db")?;
                read("--redis-db", &text, |text| self.numbered.take(text))?;
            }
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }

    /// The door, with its databases.
    pub(in crate::args) fn settled(self) -> Result<Option<Redis>, UsageError> {
        match self.door {
            Some(Redis::Alone(at, _)) => Ok(Some(Redis::Alone(at, self.numbered))),
            other if self.numbered == Numbered::default() => Ok(other),
            Some(Redis::Cluster(_)) | None => Err(UsageError::Without("--redis-db", "--redis")),
        }
    }
}
