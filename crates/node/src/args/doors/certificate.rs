//! The files of what proves who a node is to its clients.

use std::io;
use std::path::PathBuf;

use oleaph_tls::{Spoken, Tls};
use zeroize::Zeroizing;

use crate::args::UsageError;

/// The files of a certificate and its key, which others may replace while
/// the node runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    chain: PathBuf,
    key: PathBuf,
}

/// What the files of a [`Certificate`] held once.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Held {
    chain: Vec<u8>,
    key: Zeroizing<Vec<u8>>,
}

impl Certificate {
    /// The one in the file `chain`, whose key is in another.
    pub(crate) const fn new(chain: PathBuf, key: PathBuf) -> Self {
        Self { chain, key }
    }

    /// The one whose files two options name, each given with what it says:
    /// `None` when neither does.
    pub(in crate::args) fn given(
        (certificate, chain): (&'static str, Option<PathBuf>),
        (secret, key): (&'static str, Option<PathBuf>),
    ) -> Result<Option<Self>, UsageError> {
        match (chain, key) {
            (Some(chain), Some(key)) => Ok(Some(Self::new(chain, key))),
            (None, None) => Ok(None),
            (Some(_), None) => Err(UsageError::Without(certificate, secret)),
            (None, Some(_)) => Err(UsageError::Without(secret, certificate)),
        }
    }

    /// What the files hold now.
    pub(crate) fn held(&self) -> io::Result<Held> {
        let read = |path: &PathBuf| {
            let told = |error| io::Error::other(format!("{}: {error}", path.display()));
            std::fs::read(path).map_err(told)
        };
        Ok(Held {
            chain: read(&self.chain)?,
            key: read(&self.key)?.into(),
        })
    }
}

impl Held {
    /// How to encrypt with it what is `spoken`.
    pub(crate) fn tls(&self, spoken: &[Spoken]) -> io::Result<Tls> {
        Tls::new((&self.chain, &self.key), spoken).map_err(io::Error::other)
    }

    /// Has `tls` go by it from now on.
    pub(crate) fn renew(&self, tls: &Tls) -> io::Result<()> {
        tls.renew(&self.chain, &self.key).map_err(io::Error::other)
    }
}
