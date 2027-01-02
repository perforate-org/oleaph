//! The door for Redis clients: `--redis`, `--redis-cluster` and `--redis-db`,
//! and who may come in by it.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use oleaph_crypto::Principal;
use oleaph_meta::{HostName, SpaceName};

use crate::args::{Certificate, Gateway, Joins, Taken, UsageError, addr, read};

/// The options that say who is let in.
const ANYONE: &str = "--redis-anyone";
const WRITER: &str = "--redis-writer";
const PASSWORDS: &str = "--redis-passwords";

/// Those that say what proves who the node is.
const CERTIFICATE: &str = "--redis-cert";
const KEY: &str = "--redis-key";

/// The name of the node in a Redis Cluster.
const NAME: &str = "--redis-cluster-name";

/// How a node serves Redis clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redis {
    served: Served,
    guarding: Guarding,
}

/// What a node serves to Redis clients, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Served {
    /// As one Redis server, at this address: it forwards what other nodes
    /// lead. Its clients reach the default space as database 0, and
    /// these by the numbers they select.
    Alone(SocketAddr, Numbered),
    /// As a node of a Redis Cluster, at this address: it sends a client to
    /// the node that leads a key's shard, by the name that node has here, if
    /// any, or else by its address.
    Cluster(SocketAddr, Option<HostName>),
}

impl Redis {
    /// What it serves them.
    #[must_use]
    pub const fn served(&self) -> &Served {
        &self.served
    }

    /// Whom it lets in.
    #[must_use]
    pub const fn guarding(&self) -> &Guarding {
        &self.guarding
    }

    /// Where it serves them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        match self.served {
            Served::Alone(addr, _) | Served::Cluster(addr, _) => addr,
        }
    }
}

impl Served {
    /// The name that clients are to reach it by, if it has one.
    #[must_use]
    pub const fn host(&self) -> Option<&HostName> {
        match self {
            Self::Cluster(_, host) => host.as_ref(),
            Self::Alone(..) => None,
        }
    }
}

/// Who may connect as a Redis client, and what that is encrypted with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarding {
    let_in: LetIn,
    certificate: Option<Certificate>,
}

/// Who may connect as a Redis client.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LetIn {
    /// Whoever does.
    Anyone,
    /// Those who show who they are.
    Known {
        /// By a pass.
        writers: BTreeSet<Principal>,
        /// By a password of which this file holds the digest.
        passwords: Option<PathBuf>,
    },
}

impl Guarding {
    /// Who may connect.
    #[must_use]
    pub const fn let_in(&self) -> &LetIn {
        &self.let_in
    }

    /// The file of the passwords, if there is one.
    #[must_use]
    pub fn passwords(&self) -> Option<&Path> {
        match &self.let_in {
            LetIn::Known { passwords, .. } => passwords.as_deref(),
            LetIn::Anyone => None,
        }
    }

    /// What it is encrypted with, if it is.
    #[must_use]
    pub const fn certificate(&self) -> Option<&Certificate> {
        self.certificate.as_ref()
    }
}

/// What the options read so far say of who may connect, in whatever order they
/// come.
#[derive(Debug, Default)]
struct Guarded {
    anyone: Option<LetIn>,
    writers: BTreeSet<Principal>,
    passwords: Option<PathBuf>,
    chain: Option<PathBuf>,
    key: Option<PathBuf>,
}

impl Guarded {
    /// Takes `option`, and its value if it has one, if it is one of those.
    fn take(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            ANYONE => self.anyone = Some(LetIn::Anyone),
            WRITER => {
                let writer: Principal = read(WRITER, &value(WRITER)?, |text| text.parse().ok())?;
                self.writers.extend([writer]);
            }
            PASSWORDS => self.passwords = Some(value(PASSWORDS)?.into()),
            CERTIFICATE => self.chain = Some(value(CERTIFICATE)?.into()),
            KEY => self.key = Some(value(KEY)?.into()),
            _ => return Err(UsageError::Option(option.to_owned())),
        }
        Ok(())
    }

    /// One of those given, if any is.
    fn given(&self) -> Option<&'static str> {
        let given = [
            (ANYONE, self.anyone.is_some()),
            (WRITER, !self.writers.is_empty()),
            (PASSWORDS, self.passwords.is_some()),
            (CERTIFICATE, self.chain.is_some()),
            (KEY, self.key.is_some()),
        ];
        let mut given = given.into_iter().filter(|(_, is_given)| *is_given);
        given.next().map(|(option, _)| option)
    }

    /// Who may connect `at` the address that `door` gave.
    ///
    /// Who is let in is to be said, unless only this machine reaches it: that
    /// anyone may change everything is nothing to find out later. And what one
    /// shows is to be read by nobody on the way.
    fn settled(self, (door, at): (&'static str, SocketAddr)) -> Result<Guarding, UsageError> {
        let is_within = at.ip().to_canonical().is_loopback();
        let certificate = Certificate::given((CERTIFICATE, self.chain), (KEY, self.key))?;
        let known = match (&self.passwords, self.writers.is_empty()) {
            (Some(_), _) => Some(PASSWORDS),
            (None, false) => Some(WRITER),
            (None, true) => None,
        };
        let let_in = match (self.anyone, known) {
            (Some(_), Some(other)) => return Err(UsageError::Both(ANYONE, other)),
            (Some(anyone), None) => anyone,
            (None, None) if is_within => LetIn::Anyone,
            (None, None) => return Err(UsageError::Open(door, at)),
            (None, Some(option)) if certificate.is_none() && !is_within => {
                return Err(UsageError::Without(option, CERTIFICATE));
            }
            (None, Some(_)) => LetIn::Known {
                writers: self.writers,
                passwords: self.passwords,
            },
        };
        Ok(Guarding {
            let_in,
            certificate,
        })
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
    door: Option<Served>,
    /// Those by number, which only a server that stands alone takes.
    numbered: Numbered,
    host: Option<HostName>,
    guarded: Guarded,
}

impl Databases {
    /// Notes the `value` of `option`, one of those that start with `--redis`.
    pub(in crate::args) fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--redis" => {
                let at = read("--redis", &value("--redis")?, addr)?;
                self.door = Some(Served::Alone(at, Numbered::default()));
            }
            "--redis-cluster" => {
                let at = value("--redis-cluster")?;
                self.door = Some(Served::Cluster(read("--redis-cluster", &at, addr)?, None));
            }
            "--redis-db" => {
                let text = value("--redis-db")?;
                read("--redis-db", &text, |text| self.numbered.take(text))?;
            }
            NAME => self.host = Some(read(NAME, &value(NAME)?, |text| text.parse().ok())?),
            option => self.guarded.take(option, value)?,
        }
        Ok(())
    }

    /// The door, with its databases, and who may come in by it.
    pub(in crate::args) fn settled(self) -> Result<Option<Redis>, UsageError> {
        let Some(door) = self.door else {
            let is_numbered = self.numbered != Numbered::default();
            let lost = is_numbered.then_some("--redis-db");
            let lost = lost.or_else(|| self.guarded.given());
            let lost = lost.or_else(|| self.host.map(|_host| NAME));
            return lost.map_or(Ok(None), |option| {
                Err(UsageError::Without(option, "--redis"))
            });
        };
        let (served, at) = match door {
            Served::Alone(..) if self.host.is_some() => {
                return Err(UsageError::Without(NAME, "--redis-cluster"));
            }
            Served::Alone(at, _) => (Served::Alone(at, self.numbered), ("--redis", at)),
            Served::Cluster(..) if self.numbered != Numbered::default() => {
                return Err(UsageError::Without("--redis-db", "--redis"));
            }
            Served::Cluster(at, _) => (Served::Cluster(at, self.host), ("--redis-cluster", at)),
        };
        Ok(Some(Redis {
            served,
            guarding: self.guarded.settled(at)?,
        }))
    }
}

/// Reads the arguments after `redis`.
pub(in crate::args) fn gateway(
    mut args: impl Iterator<Item = String>,
) -> Result<Gateway, UsageError> {
    let mut joins = Joins::default();
    let mut listen = Gateway::DEFAULT_LISTEN;
    let mut guarded = Guarded::default();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        let mut value = |option| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--listen" => listen = read("--listen", &value("--listen")?, addr)?,
            option => guarded.take(option, value)?,
        }
    }
    Ok(Gateway {
        joining: joins.joining()?,
        listen,
        guarding: guarded.settled(("--listen", listen))?,
    })
}

#[cfg(test)]
mod tests;
