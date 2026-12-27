use std::sync::Arc;

use rcgen::{CertifiedKey, KeyPair, generate_simple_self_signed};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, HandshakeKind, RootCertStore};

use super::{Spoken, Tls, Unusable, is_agreed};

fn certificate() -> CertifiedKey<KeyPair> {
    generate_simple_self_signed(["localhost".to_owned()]).unwrap()
}

fn pem(certificate: &CertifiedKey<KeyPair>) -> (String, String) {
    let key = certificate.signing_key.serialize_pem();
    (certificate.cert.pem(), key)
}

/// A client that trusts `certificate` alone, and says that it speaks
/// `names`.
fn trusting(certificate: &CertifiedKey<KeyPair>, names: &[&[u8]]) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(certificate.cert.der().clone()).unwrap();
    let provider = Arc::new(super::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = names.iter().map(|name| name.to_vec()).collect();
    TlsConnector::from(Arc::new(config))
}

/// How `client` met `tls`: which of the versions of HTTP they agreed on, and
/// how they shook hands. `None` when they did not.
async fn met(tls: &Tls, client: &TlsConnector) -> Option<(Vec<Spoken>, HandshakeKind)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let (near, far) = tokio::io::duplex(1 << 16);
    let name = ServerName::try_from("localhost").unwrap();
    let served = async {
        let mut stream = tls.over(near).await.ok()?;
        stream.write_all(b"hi").await.unwrap();
        stream.flush().await.unwrap();
        Some(stream)
    };
    let asked = async {
        let mut stream = client.connect(name, far).await.ok()?;
        // What the session is resumed by comes with what is said first.
        let mut said = [0; 2];
        let _read = stream.read_exact(&mut said).await.unwrap();
        stream.get_ref().1.handshake_kind()
    };
    let (served, kind) = tokio::join!(served, asked);
    let served = served?;
    let mut agreed = vec![Spoken::Http2, Spoken::Http1, Spoken::Postgres];
    agreed.retain(|spoken| is_agreed(&served, *spoken));
    Some((agreed, kind?))
}

#[tokio::test]
async fn both_go_on_with_what_the_server_likes_best_of_what_the_client_speaks() {
    let certificate = certificate();
    let (chain, key) = pem(&certificate);
    let spoken = [Spoken::Http2, Spoken::Http1];
    let tls = Tls::new((chain.as_bytes(), key.as_bytes()), &spoken).unwrap();
    for (names, expected) in [
        (&[b"http/1.1".as_slice(), b"h2"][..], vec![Spoken::Http2]),
        (&[b"http/1.1"], vec![Spoken::Http1]),
        (&[], vec![]),
    ] {
        let met = met(&tls, &trusting(&certificate, names)).await;
        assert_eq!(met.map(|(agreed, _)| agreed), Some(expected));
    }
    let other = trusting(&certificate, &[b"postgresql"]);
    assert!(met(&tls, &other).await.is_none(), "it is not spoken here");
}

#[tokio::test]
async fn a_client_that_comes_back_resumes_even_once_the_certificate_is_another() {
    let (old, new) = (certificate(), certificate());
    let tls = {
        let (chain, key) = pem(&old);
        Tls::new((chain.as_bytes(), key.as_bytes()), &[]).unwrap()
    };
    let client = trusting(&old, &[]);
    let how = async || met(&tls, &client).await.map(|(_, kind)| kind);
    assert_eq!(how().await, Some(HandshakeKind::Full));
    assert_eq!(how().await, Some(HandshakeKind::Resumed));

    let (chain, key) = pem(&new);
    tls.renew(chain.as_bytes(), key.as_bytes()).unwrap();
    assert_eq!(how().await, Some(HandshakeKind::Resumed));
    let stranger = met(&tls, &trusting(&old, &[])).await;
    assert!(stranger.is_none(), "the one before is shown no more");
    assert!(met(&tls, &trusting(&new, &[])).await.is_some());
}

#[tokio::test]
async fn a_certificate_of_no_use_leaves_the_one_before() {
    let certificate = certificate();
    let (chain, key) = pem(&certificate);
    let (_, other) = pem(&self::certificate());
    let tls = Tls::new((chain.as_bytes(), key.as_bytes()), &[]).unwrap();
    let mixed = tls.renew(chain.as_bytes(), other.as_bytes());
    assert!(matches!(mixed, Err(Unusable::Tls(_))), "another's key");
    let none = tls.renew(chain.as_bytes(), b"none");
    assert!(matches!(none, Err(Unusable::Pem(_))));
    assert!(met(&tls, &trusting(&certificate, &[])).await.is_some());
}

#[test]
fn what_a_server_shows_is_not_told_with_its_key() {
    let (chain, key) = pem(&certificate());
    let tls = Tls::new((chain.as_bytes(), key.as_bytes()), &[]).unwrap();
    let told = format!("{:?}", tls.shown);
    assert_eq!(told, "Shown { .. }");
}
