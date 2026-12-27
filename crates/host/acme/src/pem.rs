//! A certificate as it is kept.

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;

use crate::Error;
use crate::term::Term;

/// A certificate, those that vouch for it, and its key, all in PEM.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Pem(String);

impl Pem {
    pub(crate) const fn new(pem: String) -> Self {
        Self(pem)
    }

    pub(crate) const fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// How long the certificate lasts.
    pub(crate) fn term(&self) -> Result<Term, Error> {
        let certificate =
            CertificateDer::from_pem_slice(self.as_bytes()).map_err(|_| Error::Unread)?;
        Term::of(&certificate).ok_or(Error::Unread)
    }
}
