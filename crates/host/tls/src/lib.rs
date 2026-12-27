//! What encrypts the connections of clients, and shows them that a node is
//! who they mean.
//!
//! A [`Tls`] shows the certificate it was given last, so that one that was
//! renewed needs no restart, and the sessions of clients that come back go
//! on without another handshake in full. What they resume by is with the
//! client, sealed by keys that change every few hours ([`Ticketer`]): the
//! node keeps nothing of a client that left.

use std::fmt;
use std::io;
use std::sync::Arc;

use parking_lot::RwLock;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs::{self, Ticketer};
use tokio_rustls::rustls::pki_types::pem::{self, PemObject as _};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{self, ServerConfig};
pub use tokio_rustls::server::TlsStream;

/// What is spoken over a connection once it is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Spoken {
    /// Version 2 of HTTP.
    Http2,
    /// Version 1.1 of it.
    Http1,
    /// The protocol of `PostgreSQL`.
    Postgres,
}

impl Spoken {
    /// Its name, as a client says that it speaks it (ALPN, RFC 7301).
    const fn name(self) -> &'static [u8] {
        match self {
            Self::Http2 => b"h2",
            Self::Http1 => b"http/1.1",
            Self::Postgres => b"postgresql",
        }
    }
}

/// How a server encrypts, and what proves that it is who it says.
#[derive(Debug, Clone)]
pub struct Tls {
    config: Arc<ServerConfig>,
    shown: Arc<Shown>,
}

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

/// The certificate that is shown to whoever connects now.
struct Shown(RwLock<Arc<CertifiedKey>>);

impl fmt::Debug for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shown").finish_non_exhaustive()
    }
}

impl ResolvesServerCert for Shown {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0.read()))
    }
}

impl Tls {
    /// By the certificate in `chain`, after which come those that vouch for
    /// it, and its `key`, all in PEM. What is `spoken` over it, the server
    /// likes best first.
    ///
    /// Keys are exchanged in a way that stands against a quantum computer
    /// where the client offers one first: the client's order is what counts.
    ///
    /// # Errors
    ///
    /// [`Unusable`].
    pub fn new((chain, key): (&[u8], &[u8]), spoken: &[Spoken]) -> Result<Self, Unusable> {
        let shown = Arc::new(Shown(RwLock::new(certified(chain, key)?)));
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::<Shown>::clone(&shown));
        config.alpn_protocols = spoken.iter().map(|one| one.name().to_vec()).collect();
        config.ticketer = Ticketer::new()?;
        Ok(Self {
            config: Arc::new(config),
            shown,
        })
    }

    /// Goes by another certificate from the next connection on, given as in
    /// [`Tls::new`].
    ///
    /// # Errors
    ///
    /// [`Unusable`]. The one before stays then.
    pub fn renew(&self, chain: &[u8], key: &[u8]) -> Result<(), Unusable> {
        let certified = certified(chain, key)?;
        *self.shown.0.write() = certified;
        Ok(())
    }

    /// Encrypts `stream`, whose client is about to begin that.
    ///
    /// # Errors
    ///
    /// When the client leaves, or they do not come to terms.
    pub async fn over<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
    ) -> io::Result<TlsStream<S>> {
        TlsAcceptor::from(Arc::clone(&self.config))
            .accept(stream)
            .await
    }
}

/// Whether the client of `stream` said that it speaks `spoken`, and that is
/// what they went on with.
#[must_use]
pub fn is_agreed<S>(stream: &TlsStream<S>, spoken: Spoken) -> bool {
    stream.get_ref().1.alpn_protocol() == Some(spoken.name())
}

/// The certificate of `chain` and its `key`, once they go together.
fn certified(chain: &[u8], key: &[u8]) -> Result<Arc<CertifiedKey>, Unusable> {
    let chain: Vec<_> = CertificateDer::pem_slice_iter(chain).collect::<Result<_, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(key)?;
    let certified = CertifiedKey::from_der(chain, key, &aws_lc_rs::default_provider())?;
    Ok(Arc::new(certified))
}

#[cfg(test)]
mod tests;
