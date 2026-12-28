//! What shows an authority who runs a name.

use std::sync::Arc;

use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::server::ClientHello;
use tokio_rustls::rustls::sign::{CertifiedKey, SingleCertAndKey};

use crate::{Unusable, certificates};

/// What an authority that checks who runs a name says that it speaks
/// (RFC 8737): nothing but the handshake.
pub(crate) const PROVING: &[u8] = b"acme-tls/1";

/// Shows an authority who runs a name, in one handshake.
#[derive(Debug, Clone)]
pub struct Proof(Arc<ServerConfig>);

impl Proof {
    /// By the certificate in `chain`, whose key is `key`, both in PEM. Only
    /// the authority knows what the part of it is that it asked for.
    ///
    /// # Errors
    ///
    /// [`Unusable`].
    pub fn new(chain: &[u8], key: &[u8]) -> Result<Self, Unusable> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let (chain, key) = certificates::read(chain, key)?;
        let key = provider.key_provider.load_private_key(key)?;
        let shown = Arc::new(CertifiedKey::new(chain, key));
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(SingleCertAndKey::from(shown)));
        config.alpn_protocols = vec![PROVING.to_vec()];
        Ok(Self(Arc::new(config)))
    }

    /// How to shake hands with the authority.
    pub(crate) const fn config(&self) -> &Arc<ServerConfig> {
        &self.0
    }
}

/// Whether `hello` is an authority's that checks who runs a name.
pub(crate) fn is_asked(hello: &ClientHello<'_>) -> bool {
    let mut spoken = hello.alpn().into_iter().flatten();
    spoken.any(|spoken| spoken == PROVING)
}
