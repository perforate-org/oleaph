//! Connections that nobody else can read.

use std::io;
use std::sync::Arc;

use parking_lot::RwLock;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::{self, PemObject as _};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::server::TlsStream;

use crate::line::Duplex;

/// What a client says that it speaks over TLS, where it says so.
const ALPN: &[u8] = b"postgresql";

/// How a server encrypts, and what proves that it is who it says.
#[derive(Debug, Clone)]
pub struct Tls(Arc<RwLock<Arc<ServerConfig>>>);

/// Why a server cannot encrypt with a certificate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unusable {
    /// Its file does not say what one is to.
    #[error("it is not in PEM: {0}")]
    Pem(#[from] pem::Error),
    /// The certificate and the key do not go together, or are not supported.
    #[error("the certificate cannot be used: {0}")]
    Tls(#[from] rustls::Error),
}

/// Whether what a client says and is told is read by nobody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Privacy {
    /// It is encrypted, or goes from the machine to itself.
    Private,
    /// Whoever is on the way can read it.
    Open,
}

impl Tls {
    /// By the certificate in `chain`, after which come those that vouch for
    /// it, and its `key`, all in PEM.
    ///
    /// # Errors
    ///
    /// [`Unusable`].
    pub fn new(chain: &[u8], key: &[u8]) -> Result<Self, Unusable> {
        let config = config(chain, key)?;
        Ok(Self(Arc::new(RwLock::new(Arc::new(config)))))
    }

    /// Goes by another certificate from the next connection on, as
    /// [`Tls::new`] does.
    ///
    /// # Errors
    ///
    /// [`Unusable`]. The one before stays then.
    pub fn renew(&self, chain: &[u8], key: &[u8]) -> Result<(), Unusable> {
        let config = Arc::new(config(chain, key)?);
        *self.0.write() = config;
        Ok(())
    }

    /// Encrypts `stream`, whose client is about to begin that.
    pub(crate) async fn over(
        &self,
        stream: Box<dyn Duplex>,
    ) -> io::Result<TlsStream<Box<dyn Duplex>>> {
        let config = Arc::clone(&self.0.read());
        TlsAcceptor::from(config).accept(stream).await
    }
}

/// Whether the client of `stream` said that it speaks what is spoken here.
pub(crate) fn is_agreed<T>(stream: &TlsStream<T>) -> bool {
    stream.get_ref().1.alpn_protocol() == Some(ALPN)
}

/// Keys are exchanged in a way that stands against a quantum computer where
/// the client offers one first: the client's order is what counts.
fn config(chain: &[u8], key: &[u8]) -> Result<ServerConfig, Unusable> {
    let chain: Vec<_> = CertificateDer::pem_slice_iter(chain).collect::<Result<_, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(key)?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(config)
}
