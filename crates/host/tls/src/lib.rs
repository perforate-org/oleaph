//! What encrypts the connections of clients, and shows them that a node is
//! who they mean.
//!
//! A [`Tls`] shows what its [`Certificates`] hold as a client comes, so that
//! one that was renewed needs no restart, and the sessions of clients that
//! come back go on without another handshake in full. What they resume by is
//! with the client, sealed by keys that change every few hours
//! ([`Ticketer`]): the node keeps nothing of a client that left.
//!
//! One that has somebody who [`Certifies`] lets them have a certificate made
//! for the name a client asks for, while the client waits.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_rustls::rustls::crypto::aws_lc_rs::{self, Ticketer};
use tokio_rustls::rustls::pki_types::pem;
use tokio_rustls::rustls::server::Acceptor;
use tokio_rustls::rustls::{self, ServerConfig};
pub use tokio_rustls::server::TlsStream;
use tokio_rustls::{LazyConfigAcceptor, StartHandshake};

pub use crate::certificates::Certificates;
pub use crate::proof::Proof;

mod certificates;
mod proof;

/// How long a client has to begin the handshake, and to end it.
const PATIENCE: Duration = Duration::from_secs(10);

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

/// Whoever has certificates made.
pub trait Certifies: Send + Sync {
    /// Has one made for `name`, in lowercase, and shown, if the server is to
    /// have one: ends once it is, or will not be for now.
    fn certify<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'asked>>;

    /// What to show an authority that checks who runs `name`, if one was
    /// asked to.
    fn proof<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = Option<Proof>> + Send + 'asked>>;
}

/// How a server encrypts, and what proves that it is who it says.
#[derive(Clone)]
pub struct Tls {
    config: Arc<ServerConfig>,
    certificates: Certificates,
    certifies: Option<Arc<dyn Certifies>>,
}

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tls")
            .field("certificates", &self.certificates)
            .finish_non_exhaustive()
    }
}

impl Tls {
    /// By the certificate in `chain`, after which come those that vouch for
    /// it, and its `key`, all in PEM. What is `spoken` over it, the server
    /// likes best first.
    ///
    /// # Errors
    ///
    /// [`Unusable`].
    pub fn new((chain, key): (&[u8], &[u8]), spoken: &[Spoken]) -> Result<Self, Unusable> {
        let certificates = Certificates::default();
        certificates.show(chain, key)?;
        Self::showing(certificates, spoken)
    }

    /// By `certificates`, whichever they are by then, for what is `spoken`,
    /// as [`Tls::new`] has it.
    ///
    /// Keys are exchanged in a way that stands against a quantum computer
    /// where the client offers one first: the client's order is what counts.
    ///
    /// # Errors
    ///
    /// When the machine has no randomness to seal tickets with.
    pub fn showing(certificates: Certificates, spoken: &[Spoken]) -> Result<Self, Unusable> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(certificates.resolver());
        config.alpn_protocols = spoken.iter().map(|one| one.name().to_vec()).collect();
        config.ticketer = Ticketer::new()?;
        Ok(Self {
            config: Arc::new(config),
            certificates,
            certifies: None,
        })
    }

    /// The same, where `certifies` has certificates made for the names that
    /// clients ask for and there is none of. It proves who runs a name to an
    /// authority by [`Certifies::proof`].
    #[must_use]
    pub fn certified_by(mut self, certifies: Arc<dyn Certifies>) -> Self {
        self.certifies = Some(certifies);
        self
    }

    /// Those it shows.
    #[must_use]
    pub const fn certificates(&self) -> &Certificates {
        &self.certificates
    }

    /// Goes by another certificate from the next connection on, given as in
    /// [`Tls::new`].
    ///
    /// # Errors
    ///
    /// [`Unusable`]. The one before stays then.
    pub fn renew(&self, chain: &[u8], key: &[u8]) -> Result<(), Unusable> {
        self.certificates.show(chain, key)
    }

    /// Encrypts `stream`, whose client is about to begin that.
    ///
    /// # Errors
    ///
    /// When the client leaves or takes too long, they do not come to terms,
    /// or it is an authority, which came for the handshake alone.
    pub async fn over<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
    ) -> io::Result<TlsStream<S>> {
        let begun = LazyConfigAcceptor::new(Acceptor::default(), stream);
        let begun = timeout(PATIENCE, begun).await??;
        let (name, is_proving) = {
            let hello = begun.client_hello();
            let name = hello.server_name().map(str::to_ascii_lowercase);
            (name, proof::is_asked(&hello))
        };
        match (&self.certifies, name) {
            (Some(certifies), Some(name)) if is_proving => {
                prove(certifies.as_ref(), &name, begun).await?;
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            (Some(certifies), Some(name)) if !self.certificates.covers(&name) => {
                certifies.certify(&name).await;
            }
            _ => {}
        }
        let config = Arc::clone(&self.config);
        timeout(PATIENCE, begun.into_stream(config)).await?
    }
}

/// Shows the authority that has `begun` who runs `name`, where `certifies`
/// knows how.
async fn prove<S: AsyncRead + AsyncWrite + Unpin>(
    certifies: &dyn Certifies,
    name: &str,
    begun: StartHandshake<S>,
) -> io::Result<()> {
    if let Some(proof) = timeout(PATIENCE, certifies.proof(name)).await? {
        let config = Arc::clone(proof.config());
        let _shown = timeout(PATIENCE, begun.into_stream(config)).await??;
    }
    Ok(())
}

/// Whether the client of `stream` said that it speaks `spoken`, and that is
/// what they went on with.
#[must_use]
pub fn is_agreed<S>(stream: &TlsStream<S>, spoken: Spoken) -> bool {
    stream.get_ref().1.alpn_protocol() == Some(spoken.name())
}

#[cfg(test)]
mod tests;
