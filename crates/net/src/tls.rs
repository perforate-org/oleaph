//! TLS 1.3 with raw public keys (RFC 7250) in both directions.
//!
//! There are no certificates and no certificate authorities. As on ICP,
//! where a node's TLS key is registered for it, a replica is known by its
//! transport key: the client checks that the server holds the key the
//! membership lists for it, and the server checks that the client holds a
//! key its [`Roster`] trusts.
//!
//! A handshake is signed with the algorithm of the signer's transport key,
//! [`KeyPurpose::Transport`]'s, by the TLS signature scheme that
//! [`Algorithm::tls_scheme`] names; a peer must sign with the scheme of
//! the key it presents.
//!
//! The key exchange is post-quantum: X25519MLKEM768, which combines X25519
//! with ML-KEM-768 (FIPS 203) so that the traffic stays secret unless both
//! are broken. A replica offers and accepts nothing else, since every peer
//! is an Oleaph DB replica: no one can push a handshake down to a classical
//! exchange, and traffic recorded today cannot be read once a quantum
//! computer breaks X25519.

use std::fmt;
use std::sync::Arc;

use oleaph_crypto::{
    Algorithm, KeyPurpose, NodeSecret, Principal, Resistance, ResistantKey, SigningKey,
    VerifyingKey,
};
use oleaph_release::Speech;
use quinn::crypto::rustls::HandshakeData;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, ResolvesClientCert};
use rustls::crypto::{CryptoProvider, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
    UnixTime,
};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, PeerIncompatible,
    SignatureScheme,
};

use super::roster::Roster;

/// The ALPN protocol ids of all that this release speaks as `speeches`, the best
/// first: ends that speak nothing in common do not talk at all.
fn protocols(speeches: &[Speech]) -> Vec<Vec<u8>> {
    let names = speeches.iter().flat_map(|speech| speech.names());
    names.map(|name| name.as_bytes().to_vec()).collect()
}

/// How the two ends of `connection` agreed to talk.
pub(crate) fn agreed(connection: &quinn::Connection) -> Option<Speech> {
    let data = connection.handshake_data()?;
    let data = data.downcast::<HandshakeData>().ok()?;
    Speech::of(&data.protocol?)
}

/// The TLS signature scheme of `algorithm`, if TLS 1.3 has one.
fn scheme(algorithm: Algorithm) -> Option<SignatureScheme> {
    algorithm.tls_scheme().map(SignatureScheme::from)
}

/// The signature schemes a replica accepts: those TLS 1.3 names of
/// algorithms that resist a quantum computer, which alone transport keys
/// may use.
fn schemes() -> Vec<SignatureScheme> {
    Algorithm::ALL
        .into_iter()
        .filter(|algorithm| algorithm.resistance() == Resistance::PostQuantum)
        .filter_map(scheme)
        .collect()
}

/// The cryptography every replica's TLS uses: aws-lc-rs, limited to the
/// post-quantum key exchange.
fn provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768],
        ..rustls::crypto::aws_lc_rs::default_provider()
    }
}

/// This replica's transport key, ready for TLS.
#[derive(Debug, Clone)]
pub(crate) struct Identity {
    provider: Arc<CryptoProvider>,
    key: Arc<CertifiedKey>,
}

impl Identity {
    /// The transport identity derived from `secret`.
    pub(crate) fn new(secret: &NodeSecret) -> Result<Self, Error> {
        Self::holding(&secret.signing_key(KeyPurpose::Transport))
    }

    /// The transport identity of `signing`, of any algorithm TLS names.
    fn holding(signing: &SigningKey) -> Result<Self, Error> {
        let provider = Arc::new(provider());
        let signer = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                signing.to_pkcs8(),
            )))?;
        let spki = signing.verifying_key().to_spki();
        let key = CertifiedKey::new(vec![CertificateDer::from(spki)], signer);
        Ok(Self {
            provider,
            key: Arc::new(key),
        })
    }

    /// The public half of the key.
    pub(crate) fn key(&self) -> Option<ResistantKey> {
        presented_key(self.key.cert.first()?)
    }

    /// The configuration for accepting connections from replicas `roster`
    /// trusts.
    pub(crate) fn server(&self, roster: Arc<Roster>) -> Result<rustls::ServerConfig, Error> {
        let verifier = Arc::new(Trusted {
            roster,
            provider: Arc::clone(&self.provider),
        });
        let resolver: Arc<dyn ResolvesServerCert> = Arc::new(
            AlwaysResolvesServerRawPublicKeys::new(Arc::clone(&self.key)),
        );
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(resolver);
        config.alpn_protocols = protocols(&Speech::ALL);
        Ok(config)
    }

    /// The configuration for connecting to the replica that holds `expected`,
    /// to talk to it as `speech`.
    pub(crate) fn client(
        &self,
        expected: &ResistantKey,
        speech: Speech,
    ) -> Result<rustls::ClientConfig, Error> {
        self.reaching(Holder::Key(expected.key().to_spki()), speech)
    }

    /// The configuration for connecting to the replica whose key
    /// `principal` is the hash of, as a client.
    pub(crate) fn seeking(&self, principal: Principal) -> Result<rustls::ClientConfig, Error> {
        self.reaching(Holder::Principal(principal), Speech::Clients)
    }

    fn reaching(&self, holder: Holder, speech: Speech) -> Result<rustls::ClientConfig, Error> {
        let verifier = Arc::new(Expected {
            holder,
            provider: Arc::clone(&self.provider),
        });
        let resolver: Arc<dyn ResolvesClientCert> = Arc::new(
            AlwaysResolvesClientRawPublicKeys::new(Arc::clone(&self.key)),
        );
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(resolver);
        config.alpn_protocols = protocols(&[speech]);
        Ok(config)
    }
}

/// The public key a peer presented in the handshake, unless a quantum
/// computer breaks it.
pub(crate) fn presented_key(spki: &[u8]) -> Option<ResistantKey> {
    ResistantKey::new(VerifyingKey::from_spki(spki)?).ok()
}

/// The transport key the peer of `connection` authenticated with.
pub(crate) fn peer_key(connection: &quinn::Connection) -> Option<ResistantKey> {
    let identity = connection.peer_identity()?;
    let certificates = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    presented_key(certificates.first()?)
}

/// Checks the handshake signature of `spki` over `message`, which must be
/// by the scheme of the key's algorithm.
fn verify_signature(
    provider: &CryptoProvider,
    message: &[u8],
    spki: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    let key = presented_key(spki).ok_or(CertificateError::BadEncoding)?;
    if scheme(key.key().algorithm()) != Some(dss.scheme) {
        return Err(PeerIncompatible::NoSignatureSchemesInCommon.into());
    }
    verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(spki.as_ref()),
        dss,
        &provider.signature_verification_algorithms,
    )
}

/// What a client knows of the key that its server holds.
enum Holder {
    /// The key, as a DER `SubjectPublicKeyInfo`.
    Key(Vec<u8>),
    /// The hash of that, as a principal is.
    Principal(Principal),
}

impl Holder {
    fn holds(&self, spki: &[u8]) -> bool {
        match self {
            Self::Key(key) => key == spki,
            Self::Principal(principal) => *principal == Principal::self_authenticating(spki),
        }
    }
}

impl fmt::Debug for Holder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(spki) => f.debug_tuple("Key").field(&presented_key(spki)).finish(),
            Self::Principal(principal) => principal.fmt(f),
        }
    }
}

/// Accepts the server that holds one expected key.
struct Expected {
    holder: Holder,
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Expected")
            .field("holder", &self.holder)
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for Expected {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self.holder.holds(end_entity) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls13RequiredForQuic.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(&self.provider, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Accepts clients whose key the roster trusts.
#[derive(Debug)]
struct Trusted {
    roster: Arc<Roster>,
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for Trusted {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        presented_key(end_entity)
            .and_then(|key| self.roster.identify(key.key()))
            .map(|_| ClientCertVerified::assertion())
            .ok_or_else(|| CertificateError::ApplicationVerificationFailure.into())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls13RequiredForQuic.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(&self.provider, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_crypto::{
        Algorithm, KeyPurpose, NodeSecret, Principal, ResistantKey, SigningKey, VerifyingKey,
    };
    use rustls::crypto::{CryptoProvider, SupportedKxGroup};
    use rustls::pki_types::ServerName;
    use rustls::server::AlwaysResolvesServerRawPublicKeys;
    use rustls::{ClientConnection, IoState, NamedGroup, ServerConnection, SignatureScheme};

    use super::{Expected, Holder, Identity, scheme, schemes};

    /// A server that holds `identity`'s key and asks clients for none.
    fn server(identity: &Identity) -> rustls::ServerConfig {
        let mut config =
            rustls::ServerConfig::builder_with_provider(Arc::clone(&identity.provider))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                    Arc::clone(&identity.key),
                )));
        config.alpn_protocols = super::protocols(&[oleaph_release::Speech::Nodes]);
        config
    }

    /// Runs a handshake in memory, and returns the client's side of it.
    fn handshake(
        client: rustls::ClientConfig,
        server: rustls::ServerConfig,
    ) -> Result<ClientConnection, Box<dyn std::error::Error>> {
        let mut client = ClientConnection::new(Arc::new(client), ServerName::try_from("oleaph")?)?;
        let mut server = ServerConnection::new(Arc::new(server))?;
        while client.is_handshaking() || server.is_handshaking() {
            let mut bytes = Vec::new();
            while client.wants_write() {
                let _: usize = client.write_tls(&mut bytes)?;
            }
            deliver(&mut server, &bytes)?;
            bytes.clear();
            while server.wants_write() {
                let _: usize = server.write_tls(&mut bytes)?;
            }
            deliver(&mut client, &bytes)?;
        }
        Ok(client)
    }

    /// Hands `connection` all of `bytes`, which may be more than one read
    /// takes: an ML-DSA flight is.
    fn deliver<D>(
        connection: &mut rustls::ConnectionCommon<D>,
        mut bytes: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        while !bytes.is_empty() {
            let _: usize = connection.read_tls(&mut bytes)?;
            let _: IoState = connection.process_new_packets()?;
        }
        Ok(())
    }

    /// A client with `provider` that expects `secret`'s server and
    /// presents no key of its own.
    fn client(provider: Arc<CryptoProvider>, secret: &NodeSecret) -> rustls::ClientConfig {
        let key = secret.public_key(KeyPurpose::Transport);
        expecting(provider, Holder::Key(key.to_spki()))
    }

    /// A client with `provider` that expects the server `holder` names and
    /// presents no key of its own.
    fn expecting(provider: Arc<CryptoProvider>, holder: Holder) -> rustls::ClientConfig {
        let verifier = Arc::new(Expected {
            holder,
            provider: Arc::clone(&provider),
        });
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        config.alpn_protocols = super::protocols(&[oleaph_release::Speech::Nodes]);
        config
    }

    //= docs/architecture.md#consensus
    //# exchange keys with X25519MLKEM768 only
    #[test]
    fn replicas_agree_on_the_post_quantum_key_exchange() {
        let secret = NodeSecret::from_seed([5; 32]);
        let identity = Identity::new(&secret).unwrap();
        let replica = client(Arc::clone(&identity.provider), &secret);
        let done = handshake(replica, server(&identity)).unwrap();
        assert_eq!(
            done.negotiated_key_exchange_group()
                .map(SupportedKxGroup::name),
            Some(NamedGroup::X25519MLKEM768),
            "hybrid X25519 and ML-KEM-768"
        );
    }

    #[test]
    fn a_replica_with_an_ml_dsa_key_signs_its_handshakes_with_it() {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [5; 32]);
        let identity = Identity::holding(&key).unwrap();
        let of = |known: &VerifyingKey| Holder::Key(known.to_spki());
        let replica = expecting(Arc::clone(&identity.provider), of(&key.verifying_key()));
        let done = handshake(replica, server(&identity)).unwrap();
        assert_eq!(
            done.peer_certificates()
                .and_then(|spki| spki.first())
                .and_then(|spki| super::presented_key(spki)),
            ResistantKey::new(key.verifying_key()).ok(),
            "the server presented its ML-DSA key"
        );
        let other = SigningKey::from_seed(Algorithm::MlDsa65, [6; 32]).verifying_key();
        let wrong = expecting(Arc::clone(&identity.provider), of(&other));
        assert!(
            handshake(wrong, server(&identity)).is_err(),
            "another key is refused"
        );
    }

    //= docs/architecture.md#consensus
    //# A node takes no key of a classical algorithm for another node or a client.
    #[test]
    fn a_classical_key_shakes_no_hands() {
        let own = Identity::new(&NodeSecret::from_seed([5; 32])).unwrap();
        for algorithm in [Algorithm::Ed25519, Algorithm::EcdsaP256] {
            let key = SigningKey::from_seed(algorithm, [5; 32]);
            let classical = Identity::holding(&key).unwrap();
            assert_eq!(classical.key(), None, "{algorithm}: no key of a node");
            let holder = Holder::Key(key.verifying_key().to_spki());
            let replica = expecting(Arc::clone(&own.provider), holder);
            assert!(
                handshake(replica, server(&classical)).is_err(),
                "{algorithm}"
            );
        }
    }

    #[test]
    fn a_server_is_known_by_the_hash_of_its_key() {
        let [own, other] = [5, 6].map(|seed| NodeSecret::from_seed([seed; 32]));
        let identity = Identity::new(&own).unwrap();
        let shaken = |secret: &NodeSecret| {
            let principal = Principal::of(&secret.public_key(KeyPurpose::Transport));
            let client = expecting(Arc::clone(&identity.provider), Holder::Principal(principal));
            handshake(client, server(&identity))
        };
        assert!(shaken(&own).is_ok(), "its own");
        assert!(shaken(&other).is_err(), "another's");
    }

    //= docs/architecture.md#consensus
    //# exchange keys with X25519MLKEM768 only
    #[test]
    fn a_classical_key_exchange_is_refused() {
        let secret = NodeSecret::from_seed([5; 32]);
        let identity = Identity::new(&secret).unwrap();
        let classical = Arc::new(CryptoProvider {
            kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519],
            ..rustls::crypto::aws_lc_rs::default_provider()
        });
        assert!(
            handshake(client(classical, &secret), server(&identity)).is_err(),
            "X25519 alone is not enough"
        );
    }

    #[test]
    fn an_expectation_shows_the_key_it_expects() {
        let key = NodeSecret::from_seed([5; 32]).public_key(KeyPurpose::Transport);
        let expected = Expected {
            holder: Holder::Key(key.to_spki()),
            provider: Arc::new(super::provider()),
        };
        assert_eq!(
            format!("{expected:?}"),
            format!("Expected {{ holder: Key(Some(ResistantKey(VerifyingKey({key})))), .. }}"),
            "debug"
        );
    }

    #[test]
    fn transport_keys_sign_with_a_scheme_replicas_accept() {
        assert_eq!(
            schemes(),
            vec![SignatureScheme::ML_DSA_65],
            "no scheme a quantum computer breaks"
        );
        let transport = scheme(KeyPurpose::Transport.algorithm()).unwrap();
        assert!(schemes().contains(&transport), "{transport:?}");
    }
}
