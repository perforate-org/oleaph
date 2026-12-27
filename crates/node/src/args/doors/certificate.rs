//! The files of what proves who a node is to its clients.

use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};

use oleaph_acme::{Authority, Files};
use oleaph_meta::SpaceName;
use oleaph_seal::Keyring;
use oleaph_tls::{Spoken, Tls};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use zeroize::Zeroizing;

use crate::args::UsageError;
use crate::args::archival::key;

/// The files of a certificate and its key, which others may replace while
/// the node runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    chain: PathBuf,
    key: PathBuf,
}

/// What a node shows its clients that it is who they mean.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Identity {
    /// A certificate that others bring.
    Held(Certificate),
    /// Those that it has made itself, one for each name.
    Issued(Issued),
    /// The first for the names it is of, and the others for the rest.
    Both(Certificate, Issued),
}

/// Who makes the certificates of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issued {
    authority: Authority,
    /// The file of who vouches for the authority, where browsers do not know
    /// it.
    root: Option<PathBuf>,
    shared: Option<Shared>,
}

/// Where nodes that a name leads to share the certificates they have made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shared {
    space: SpaceName,
    /// The file of the keys that seal them there.
    seal: PathBuf,
}

/// Where a node keeps the certificates it has made.
#[derive(Debug)]
pub(crate) enum Kept {
    /// With itself.
    Alone(Files),
    /// In `folder` of `space`, sealed by `ring`.
    Shared {
        space: SpaceName,
        folder: String,
        ring: Keyring,
    },
}

impl Shared {
    /// In a space, sealed by the keys in the file `seal`.
    pub(super) const fn new(space: SpaceName, seal: PathBuf) -> Self {
        Self { space, seal }
    }
}

impl Identity {
    /// Of what options gave, if they gave any.
    pub(super) fn of(held: Option<Certificate>, issued: Option<Issued>) -> Option<Self> {
        match (held, issued) {
            (Some(held), Some(issued)) => Some(Self::Both(held, issued)),
            (Some(held), None) => Some(Self::Held(held)),
            (None, Some(issued)) => Some(Self::Issued(issued)),
            (None, None) => None,
        }
    }

    /// The certificate that others bring.
    #[must_use]
    pub const fn held(&self) -> Option<&Certificate> {
        match self {
            Self::Held(held) | Self::Both(held, _) => Some(held),
            Self::Issued(_) => None,
        }
    }

    /// Who makes the others.
    #[must_use]
    pub const fn issued(&self) -> Option<&Issued> {
        match self {
            Self::Issued(issued) | Self::Both(_, issued) => Some(issued),
            Self::Held(_) => None,
        }
    }
}

impl Issued {
    /// By `authority`, for whom the certificate in the file `root` vouches,
    /// if given.
    pub(super) const fn by(authority: Authority, root: Option<PathBuf>) -> Self {
        Self {
            authority,
            root,
            shared: None,
        }
    }

    /// The same, `shared` with other nodes, if given.
    pub(super) fn among(self, shared: Option<Shared>) -> Self {
        Self { shared, ..self }
    }

    /// Where they are kept: below `dir`, unless they are shared. Those of
    /// each authority are apart.
    pub(crate) fn kept(&self, dir: &Path) -> io::Result<Kept> {
        let folder = self.authority.slug();
        let Some(Shared { space, seal }) = &self.shared else {
            return Files::at(dir.join(folder)).map(Kept::Alone);
        };
        Ok(Kept::Shared {
            space: space.clone(),
            folder,
            ring: key::read(seal)?,
        })
    }

    /// The authority, trusted as the file says that vouches for it.
    pub(crate) fn trusted(&self) -> io::Result<Authority> {
        let Some(root) = &self.root else {
            return Ok(self.authority.clone());
        };
        let told = |error: &dyn Display| io::Error::other(format!("{}: {error}", root.display()));
        let pem = std::fs::read(root).map_err(|error| told(&error))?;
        let roots = CertificateDer::pem_slice_iter(&pem).collect::<Result<Vec<_>, _>>();
        let roots = roots.map_err(|error| told(&error))?;
        Ok(self.authority.clone().vouched_for_by(roots))
    }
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
