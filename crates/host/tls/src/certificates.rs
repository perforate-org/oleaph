//! The certificates a server shows, which others change while it runs.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use parking_lot::RwLock;
use tokio_rustls::rustls::client::verify_server_name;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio_rustls::rustls::server::{ClientHello, ParsedCertificate, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;

use crate::Unusable;

/// The certificates of a server, from the next connection on. Clones share
/// them.
///
/// Each is given as the certificate and those that vouch for it, and its key,
/// all in PEM.
#[derive(Clone, Default)]
pub struct Certificates(Arc<RwLock<Shown>>);

/// What is shown to whom.
#[derive(Default)]
struct Shown {
    /// To those who ask for no name that has one of its own.
    general: Option<Arc<CertifiedKey>>,
    /// To those who ask for a name.
    named: HashMap<String, Arc<CertifiedKey>>,
}

impl fmt::Debug for Certificates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = self.0.read();
        f.debug_struct("Certificates")
            .field("general", &shown.general.is_some())
            .field("named", &shown.named.keys())
            .finish_non_exhaustive()
    }
}

impl Certificates {
    /// Shows the certificate in `chain`, whose key is `key`, to whoever asks
    /// for a name that has none of its own.
    ///
    /// # Errors
    ///
    /// [`Unusable`]. What was shown before stays then, here and below.
    pub fn show(&self, chain: &[u8], key: &[u8]) -> Result<(), Unusable> {
        let certified = certified(chain, key)?;
        self.0.write().general = Some(certified);
        Ok(())
    }

    /// Shows it to whoever asks for `name`, in lowercase.
    ///
    /// # Errors
    ///
    /// [`Unusable`].
    pub fn show_for(&self, name: &str, chain: &[u8], key: &[u8]) -> Result<(), Unusable> {
        let certified = certified(chain, key)?;
        let _before = self.0.write().named.insert(name.to_owned(), certified);
        Ok(())
    }

    /// Shows the one of `name` no more.
    pub fn drop_for(&self, name: &str) {
        let _dropped = self.0.write().named.remove(name);
    }

    /// Whether what is shown to those who ask for `name`, in lowercase, is of
    /// that name.
    #[must_use]
    pub fn covers(&self, name: &str) -> bool {
        let shown = self.0.read();
        shown.named.contains_key(name) || shown.general.as_ref().is_some_and(|one| is_of(one, name))
    }

    pub(crate) fn resolver(&self) -> Arc<dyn ResolvesServerCert> {
        Arc::new(self.clone())
    }
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let name = client_hello.server_name().map(str::to_ascii_lowercase);
        let shown = self.0.read();
        let named = name.and_then(|name| shown.named.get(&name));
        named.or(shown.general.as_ref()).cloned()
    }
}

/// Whether `certified` is a certificate of `name`.
fn is_of(certified: &CertifiedKey, name: &str) -> bool {
    let Ok(name) = ServerName::try_from(name) else {
        return false;
    };
    certified
        .end_entity_cert()
        .and_then(ParsedCertificate::try_from)
        .and_then(|certificate| verify_server_name(&certificate, &name))
        .is_ok()
}

/// The certificate of `chain` and its `key`, once they go together.
fn certified(chain: &[u8], key: &[u8]) -> Result<Arc<CertifiedKey>, Unusable> {
    let (chain, key) = read(chain, key)?;
    let certified = CertifiedKey::from_der(chain, key, &aws_lc_rs::default_provider())?;
    Ok(Arc::new(certified))
}

/// The certificates in `chain` and the key in `key`.
pub(crate) fn read(
    chain: &[u8],
    key: &[u8],
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), Unusable> {
    let chain = CertificateDer::pem_slice_iter(chain).collect::<Result<_, _>>()?;
    Ok((chain, PrivateKeyDer::from_pem_slice(key)?))
}
