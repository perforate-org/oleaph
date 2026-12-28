use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oleaph_fetch::Authorities;
use oleaph_tls::{Certificates, Spoken, Tls};
use parking_lot::Mutex;
use rustls::pki_types::CertificateDer;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, timeout};

use self::authority::{Fake, Years};
use super::{Authority, Error, Files, Issuer, Records, Serves};
use crate::records::{Change, Told};

mod authority;
mod client;

/// Longer than anything of a test takes.
const LONG: Duration = Duration::from_secs(20);

/// Certificates that last, and are not to be renewed yet.
const LASTING: Years = Years::new((2020, 2100), (2090, 2091));

/// Serves the names of an operator, and hears what fails.
#[derive(Clone, Default)]
struct Names {
    served: Arc<Mutex<Vec<String>>>,
    failed: Arc<Mutex<Vec<String>>>,
}

impl Serves for Names {
    fn serves<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'asked>> {
        let is_served = self.served.lock().iter().any(|served| served == name);
        Box::pin(async move { is_served })
    }

    fn failed(&self, name: &str, error: &Error) {
        self.failed.lock().push(format!("{name}: {error}"));
    }
}

/// A server whose certificates an issuer has made, until it is dropped.
struct Server {
    issuer: Issuer,
    addr: SocketAddr,
    serving: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// Lets the client of `stream` see what `tls` shows, and go.
async fn met(tls: Tls, stream: TcpStream) {
    drop(tls.over(stream).await);
}

impl Server {
    /// One that comes in by `listener`, and keeps them in `dir`.
    fn open(listener: TcpListener, authority: &Fake, dir: &Path, names: Names) -> Self {
        let files = Files::at(dir.to_owned()).unwrap();
        Self::sharing(listener, authority, files, names)
    }

    /// One that keeps them in `records`.
    fn sharing(
        listener: TcpListener,
        authority: &Fake,
        records: impl Records,
        names: Names,
    ) -> Self {
        let certificates = Certificates::default();
        let vouching = Authorities::default().and(authority.root().as_bytes());
        let authority: Authority = authority.directory().parse().unwrap();
        let authority = authority.vouched_for_by(vouching.unwrap());
        let issuer = Issuer::new(authority, records, certificates.clone(), names).unwrap();
        let tls = Tls::showing(certificates, &[Spoken::Http1]).unwrap();
        let tls = tls.certified_by(Arc::new(issuer.clone()));
        let addr = listener.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                drop(tokio::spawn(met(tls.clone(), stream)));
            }
        });
        Self {
            issuer,
            addr,
            serving,
        }
    }

    /// The certificate it shows a client of `authority` that asks for `name`.
    async fn shows(&self, name: &str, authority: &Fake) -> Option<CertificateDer<'static>> {
        let asked = (self.addr, name);
        let shown = client::shown(asked, &[b"http/1.1"], Some(authority.roots()));
        timeout(LONG, shown).await.unwrap()
    }
}

/// A server that serves the names `of` an operator, and the authority that makes its
/// certificates, as `years` say.
async fn opened(of: &[&str], years: Years, dir: &Path) -> (Server, Fake, Names) {
    let names = Names::default();
    names
        .served
        .lock()
        .extend(of.iter().map(ToString::to_string));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let authority = Fake::open(listener.local_addr().unwrap(), years).await;
    let server = Server::open(listener, &authority, dir, names.clone());
    (server, authority, names)
}

//= docs/https.md#certificates-from-an-authority
//# Each name gets a certificate of its own, when its first client comes
#[tokio::test]
async fn a_name_gets_a_certificate_as_the_first_client_asks_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let both = ["a.example", "b.example"];
    let (server, authority, names) = opened(&both, LASTING, dir.path()).await;
    let told = format!("{:?}", server.issuer);
    assert!(told.contains(&authority.directory()), "{told}");
    // Two that come at once wait for one.
    let (first, second) = tokio::join!(
        server.shows("a.example", &authority),
        server.shows("A.example", &authority),
    );
    assert!(first.is_some() && first == second);
    assert_eq!(server.shows("a.example", &authority).await, first);
    assert_eq!(authority.ordered(), [("a.example".to_owned(), false)]);
    assert_ne!(server.shows("b.example", &authority).await, first);
    assert!(server.shows("c.example", &authority).await.is_none());
    assert_eq!(authority.ordered().len(), 2, "nobody serves the last one");
    assert_eq!(authority.accounts(), 1);
    assert_eq!(*names.failed.lock(), [""; 0]);

    // Nothing of what proved it is shown any more.
    let late = client::shown((server.addr, "a.example"), &[b"acme-tls/1"], None).await;
    assert_eq!(late, None);

    drop(server);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let again = Server::open(listener, &authority, dir.path(), names);
    assert_eq!(again.shows("a.example", &authority).await, first);
    assert_eq!((authority.ordered().len(), authority.accounts()), (2, 1));
}

#[tokio::test]
async fn a_name_that_leads_elsewhere_is_not_asked_for_again_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (server, authority, names) = opened(&["a.example"], LASTING, dir.path()).await;
    // One that proves nothing.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = Server::open(
        listener,
        &authority,
        &dir.path().join("b"),
        Names::default(),
    );
    authority.lead_to(other.addr);
    assert!(server.shows("a.example", &authority).await.is_none());
    let failed = names.failed.lock().clone();
    assert!(
        failed[0].starts_with("a.example: the authority was not shown who runs it: "),
        "{failed:?}"
    );
    assert!(failed[0].contains("no certificate"), "{failed:?}");
    authority.lead_to(server.addr);
    assert!(server.shows("a.example", &authority).await.is_none());
    assert_eq!(
        (names.failed.lock().len(), authority.ordered().len()),
        (1, 1)
    );
}

#[tokio::test]
async fn a_certificate_is_renewed_when_its_authority_says() {
    let dir = tempfile::tempdir().unwrap();
    let (server, authority, names) = opened(&["a.example"], LASTING, dir.path()).await;
    let first = server.shows("a.example", &authority).await;
    server.issuer.0.look().await.unwrap();
    assert_eq!(server.shows("a.example", &authority).await, first);

    let due = Years::new((2020, 2100), (2000, 2001));
    authority.say(due);
    let before = std::mem::take(&mut *names.served.lock());
    server.issuer.0.look().await.unwrap();
    assert_eq!(authority.ordered().len(), 1, "nobody serves it any more");
    *names.served.lock() = before;
    server.issuer.0.look().await.unwrap();
    assert_eq!(*names.failed.lock(), [""; 0]);
    let second = server.shows("a.example", &authority).await;
    assert!(second.is_some() && second != first);
    let ordered = [false, true].map(|replaces| ("a.example".to_owned(), replaces));
    assert_eq!(authority.ordered(), ordered);
}

#[tokio::test]
async fn a_certificate_that_ran_out_is_shown_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let past = Years::new((2000, 2001), (2090, 2091));
    let (server, authority, names) = opened(&["a.example"], past, dir.path()).await;
    assert!(server.shows("a.example", &authority).await.is_none());
    assert_eq!(server.issuer.0.shelf.names().await.unwrap(), ["a.example"]);
    assert!(server.issuer.0.certificates.covers("a.example"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let again = Server::open(listener, &authority, dir.path(), names);
    assert!(!again.issuer.0.certificates.covers("a.example"));
    // It looks as it begins, and goes on.
    let looking = timeout(Duration::from_secs(1), server.issuer.clone().renew());
    assert!(looking.await.is_err());
    assert!(!server.issuer.0.certificates.covers("a.example"));
    assert!(server.issuer.0.shelf.names().await.unwrap().is_empty());
}

/// The records of one directory, which several issuers share.
#[derive(Clone)]
struct Shared(Arc<Files>);

impl Records for Shared {
    fn read<'asked>(&'asked self, name: &'asked str) -> Told<'asked, Option<Vec<u8>>> {
        self.0.read(name)
    }

    fn names(&self) -> Told<'_, Vec<String>> {
        self.0.names()
    }

    fn change<'asked>(&'asked self, name: &'asked str, change: Change<'asked>) -> Told<'asked, ()> {
        self.0.change(name, change)
    }
}

//= docs/https.md#nodes-that-share-certificates
//# One node has a certificate made, and all of them show it.
#[tokio::test]
async fn servers_that_share_the_records_have_one_certificate_made() {
    let dir = tempfile::tempdir().unwrap();
    let records = Shared(Arc::new(Files::at(dir.path().to_owned()).unwrap()));
    let names = Names::default();
    names.served.lock().push("a.example".to_owned());
    let [first, second, third] = [(); 3].map(|()| TcpListener::bind("127.0.0.1:0"));
    let [first, second, third] = [first.await, second.await, third.await].map(Result::unwrap);
    // The authority comes to one that nobody asks.
    let authority = Fake::open(third.local_addr().unwrap(), LASTING).await;
    let [first, second, third] = [first, second, third]
        .map(|listener| Server::sharing(listener, &authority, records.clone(), names.clone()));
    let (one, other) = tokio::join!(
        first.shows("a.example", &authority),
        second.shows("a.example", &authority),
    );
    assert!(one.is_some() && one == other);
    assert_eq!((authority.ordered().len(), authority.accounts()), (1, 1));
    let left = records.names().await.unwrap();
    assert_eq!(left.len(), 2, "the account and the certificate: {left:?}");

    // The last one shows it once it looks, and what another renewed.
    assert!(!third.issuer.0.certificates.covers("a.example"));
    third.issuer.0.look().await.unwrap();
    assert!(third.issuer.0.certificates.covers("a.example"));
    assert_eq!(third.shows("a.example", &authority).await, one);
    authority.say(Years::new((2020, 2100), (2000, 2001)));
    first.issuer.0.look().await.unwrap();
    authority.say(LASTING);
    third.issuer.0.look().await.unwrap();
    let renewed = third.shows("a.example", &authority).await;
    assert!(renewed.is_some() && renewed != one);
    assert_eq!(first.shows("a.example", &authority).await, renewed);
    assert_eq!(authority.ordered().len(), 2);
    assert_eq!(*names.failed.lock(), [""; 0]);
}

/// Records that are out of reach at first, for so many readings.
struct Late(Shared, AtomicU32);

impl Records for Late {
    fn read<'asked>(&'asked self, name: &'asked str) -> Told<'asked, Option<Vec<u8>>> {
        let fewer = |left: u32| left.checked_sub(1);
        let late = self
            .1
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, fewer);
        if late.is_ok() {
            return Box::pin(async { Err(std::io::ErrorKind::NotConnected.into()) });
        }
        self.0.read(name)
    }

    fn names(&self) -> Told<'_, Vec<String>> {
        self.0.names()
    }

    fn change<'asked>(&'asked self, name: &'asked str, change: Change<'asked>) -> Told<'asked, ()> {
        self.0.change(name, change)
    }
}

#[tokio::test]
async fn the_first_client_waits_for_the_records() {
    let dir = tempfile::tempdir().unwrap();
    let files = Shared(Arc::new(Files::at(dir.path().to_owned()).unwrap()));
    let names = Names::default();
    names.served.lock().push("a.example".to_owned());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let authority = Fake::open(listener.local_addr().unwrap(), LASTING).await;
    let records = Late(files, AtomicU32::new(2));
    let server = Server::sharing(listener, &authority, records, names.clone());
    assert!(server.shows("a.example", &authority).await.is_some());
    assert_eq!(*names.failed.lock(), [""; 0]);
}
