//! Which certificate is shown to whom.

use std::pin::Pin;
use std::sync::Arc;

use parking_lot::Mutex;
use rcgen::{CertifiedKey, KeyPair, generate_simple_self_signed};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;

use super::{pem, trusting};
use crate::proof::PROVING;
use crate::{Certificates, Certifies, Proof, Spoken, Tls};

fn certificate_of(name: &str) -> CertifiedKey<KeyPair> {
    generate_simple_self_signed([name.to_owned()]).unwrap()
}

/// Has `certificates` show `certificate` to those who ask for `name`.
fn show_for(certificates: &Certificates, name: &str, certificate: &CertifiedKey<KeyPair>) {
    let (chain, key) = pem(certificate);
    let shown = certificates.show_for(name, chain.as_bytes(), key.as_bytes());
    shown.unwrap();
}

/// How it ends for each of the two when `client` asks `tls` for `name`.
async fn ended(tls: &Tls, client: &TlsConnector, name: &'static str) -> (bool, bool) {
    let (near, far) = tokio::io::duplex(1 << 16);
    let name = ServerName::try_from(name).unwrap();
    let (served, asked) = tokio::join!(tls.over(near), client.connect(name, far));
    (served.is_ok(), asked.is_ok())
}

/// Whether a client that trusts `certificate` alone is shown it for `name`.
async fn is_shown(tls: &Tls, certificate: &CertifiedKey<KeyPair>, name: &'static str) -> bool {
    ended(tls, &trusting(certificate, &[]), name).await == (true, true)
}

#[tokio::test]
async fn whoever_asks_for_a_name_is_shown_its_own_certificate() {
    let (general, own) = (
        certificate_of("general.example"),
        certificate_of("own.example"),
    );
    let certificates = Certificates::default();
    let tls = Tls::showing(certificates.clone(), &[]).unwrap();
    assert!(!is_shown(&tls, &general, "general.example").await);
    assert!(!certificates.covers("general.example"));

    let (chain, key) = pem(&general);
    certificates.show(chain.as_bytes(), key.as_bytes()).unwrap();
    assert!(is_shown(&tls, &general, "general.example").await);
    assert!(certificates.covers("general.example"));
    assert!(!certificates.covers("own.example"));

    show_for(&certificates, "own.example", &own);
    assert!(is_shown(&tls, &own, "own.example").await);
    assert!(is_shown(&tls, &general, "general.example").await);
    assert!(certificates.covers("own.example"));
    let told = format!("{tls:?}");
    assert!(
        told.contains("general: true, named: [\"own.example\"]"),
        "{told}"
    );

    certificates.drop_for("own.example");
    assert!(!certificates.covers("own.example"));
    assert!(!is_shown(&tls, &own, "own.example").await);
}

/// Shows a certificate for each name it is asked to, and remembers them.
#[derive(Default)]
struct Maker {
    certificates: Certificates,
    asked: Mutex<Vec<String>>,
    /// What proves who runs a name, for now.
    proof: Mutex<Option<(String, Proof)>>,
}

impl Certifies for Maker {
    fn certify<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'asked>> {
        self.asked.lock().push(name.to_owned());
        let (chain, key) = pem(&certificate_of(name));
        let shown = self
            .certificates
            .show_for(name, chain.as_bytes(), key.as_bytes());
        Box::pin(async move { shown.unwrap() })
    }

    fn proof<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = Option<Proof>> + Send + 'asked>> {
        let proof = self.proof.lock().clone();
        Box::pin(async move { Some(proof.filter(|(of, _)| of == name)?.1) })
    }
}

#[tokio::test]
async fn one_is_made_for_a_name_that_has_none_and_shown_to_the_client_that_asked() {
    let general = certificate_of("general.example");
    let maker = Arc::new(Maker::default());
    let (chain, key) = pem(&general);
    let certificates = &maker.certificates;
    certificates.show(chain.as_bytes(), key.as_bytes()).unwrap();
    let tls = Tls::showing(certificates.clone(), &[Spoken::Http1]).unwrap();
    let certified_by: Arc<dyn Certifies> = Arc::<Maker>::clone(&maker);
    let tls = tls.certified_by(certified_by);
    assert!(is_shown(&tls, &general, "general.example").await);
    // Who trusts only the general one is shown another for this name.
    for _ in 0..2 {
        assert!(!is_shown(&tls, &general, "New.example").await);
    }
    assert!(certificates.covers("new.example"));
    // An authority has nothing made.
    let authority = trusting(&general, &[PROVING]);
    assert_eq!(
        ended(&tls, &authority, "other.example").await,
        (false, false)
    );
    assert_eq!(*maker.asked.lock(), ["new.example"]);
}

#[tokio::test]
async fn an_authority_is_shown_the_proof_alone_and_for_as_long_as_it_lasts() {
    let (own, proof) = (certificate_of("own.example"), certificate_of("own.example"));
    let maker = Arc::new(Maker::default());
    let certificates = maker.certificates.clone();
    show_for(&certificates, "own.example", &own);
    let tls = Tls::showing(certificates.clone(), &[Spoken::Http1]).unwrap();
    let certified_by: Arc<dyn Certifies> = Arc::<Maker>::clone(&maker);
    let tls = tls.certified_by(certified_by);
    let authority = trusting(&proof, &[PROVING]);
    assert_eq!(ended(&tls, &authority, "own.example").await, (false, false));

    let (chain, key) = pem(&proof);
    let lasting = Proof::new(chain.as_bytes(), key.as_bytes()).unwrap();
    *maker.proof.lock() = Some(("own.example".to_owned(), lasting));
    // It is let go once it has seen it.
    assert_eq!(ended(&tls, &authority, "own.example").await, (false, true));
    assert!(is_shown(&tls, &own, "own.example").await);
    *maker.proof.lock() = None;
    assert_eq!(ended(&tls, &authority, "own.example").await, (false, false));
}

#[tokio::test]
async fn a_client_that_was_greeted_tells_whom_it_means_and_what_for() {
    let certificate = certificate_of("own.example");
    let tls = Tls::showing(Certificates::default(), &[]).unwrap();
    for (names, wants) in [(&[][..], "Session"), (&[PROVING][..], "Proof")] {
        let (near, far) = tokio::io::duplex(1 << 16);
        let client = trusting(&certificate, names);
        let name = ServerName::try_from("Own.example").unwrap();
        let _asking = tokio::spawn(client.connect(name, far));
        let told = format!("{:?}", tls.greeted(near).await.unwrap());
        let expected = format!("name: Some(\"own.example\"), wants: {wants}");
        assert!(told.contains(&expected), "{told}");
    }
}
