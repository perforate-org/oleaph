//! Answers the clients of `PostgreSQL` from inside a node.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::OptionFuture;
use oleaph_client::Client;
use oleaph_net::{Near, Wall};
use oleaph_postgres::{Databases, Guard, Guests, Tls};
use oleaph_query::Known;
use oleaph_shard::NamespaceId;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use crate::args::{Certificate, Held};

/// How often the files of a certificate are looked at.
const LOOK_AT_FILES_EVERY: Duration = Duration::from_secs(10);

/// Answers SQL over the namespaces a node's client reaches, as
/// [`oleaph_postgres`] says: what the node's own replicas answer goes no
/// further. It stops when dropped.
#[derive(Debug)]
pub struct Sql {
    /// What answers, for as long as this is there.
    _task: JoinSet<()>,
    addr: SocketAddr,
}

impl Sql {
    /// Starts answering the `guests` that connect to `listener` through
    /// `client`, and encrypts with the `certificate`, if it has one.
    ///
    /// # Errors
    ///
    /// When the listener has no address, or the certificate is of no use.
    pub fn start(
        listener: TcpListener,
        client: Client<Near, Wall>,
        (guests, certificate): (Guests, Option<Certificate>),
    ) -> io::Result<Self> {
        let addr = listener.local_addr()?;
        let certified = certificate.map(Certified::of).transpose()?;
        let tls = certified.as_ref().map(|certified| certified.tls.clone());
        let guard = Guard::new(guests, tls);
        let known = Arc::new(Known::nothing());
        let namespaces = Arc::new(Namespaces { client, known });
        let looks = Arc::clone(&namespaces);
        let mut task = JoinSet::new();
        let _handle = task.spawn(async move {
            tokio::select! {
                () = oleaph_postgres::serve(listener, namespaces, guard) => {}
                Some(()) = OptionFuture::from(certified.map(Certified::renew)) => {}
                () = super::look(&looks.client, |_| {}) => {}
            }
        });
        Ok(Self { _task: task, addr })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// A certificate that is renewed when its files are.
struct Certified {
    certificate: Certificate,
    /// What the files held last.
    held: Held,
    tls: Tls,
}

impl Certified {
    fn of(certificate: Certificate) -> io::Result<Self> {
        let held = certificate.held()?;
        let tls = held.tls()?;
        Ok(Self {
            certificate,
            held,
            tls,
        })
    }

    /// Looks at the files every [`LOOK_AT_FILES_EVERY`], for good.
    async fn renew(mut self) {
        let mut every = tokio::time::interval(LOOK_AT_FILES_EVERY);
        loop {
            let _at = every.tick().await;
            if let Err(error) = self.look() {
                let said = format!("the certificate for PostgreSQL stays as it was: {error}\n");
                // Nothing is left to tell when the node cannot write either.
                drop(tokio::io::stderr().write_all(said.as_bytes()).await);
            }
        }
    }

    /// Goes by what the files hold now, if that is new. That it is of no use
    /// is said once: whoever replaces the two may not be done yet.
    fn look(&mut self) -> io::Result<()> {
        let held = match self.certificate.held() {
            Ok(held) if held != self.held => held,
            // One that is being replaced may not be there for a moment.
            Ok(_) | Err(_) => return Ok(()),
        };
        let renewed = held.renew(&self.tls);
        self.held = held;
        renewed
    }
}

/// The namespaces a node's client reaches, each a database.
struct Namespaces {
    client: Client<Near, Wall>,
    /// The catalogs its queries have read.
    known: Arc<Known>,
}

impl Databases for Namespaces {
    type Shards = Client<Near, Wall>;

    fn shards(&self) -> &Self::Shards {
        &self.client
    }

    fn known(&self) -> &Arc<Known> {
        &self.known
    }

    async fn namespace(&self, name: &str) -> Option<NamespaceId> {
        super::named(&self.client, name).await
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rcgen::generate_simple_self_signed;

    use super::{Certificate, Certified};

    #[test]
    fn a_certificate_of_no_use_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
        let made = generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        fs::write(&chain, made.cert.pem()).unwrap();
        fs::write(&key, made.signing_key.serialize_pem()).unwrap();
        let mut certified = Certified::of(Certificate::new(chain.clone(), key)).unwrap();
        assert!(certified.look().is_ok(), "nothing is new");
        fs::write(&chain, "none").unwrap();
        assert!(certified.look().is_err());
        assert!(certified.look().is_ok(), "it is no news");
        fs::remove_file(&chain).unwrap();
        assert!(certified.look().is_ok(), "it is being replaced");
        fs::write(&chain, made.cert.pem()).unwrap();
        assert!(certified.look().is_ok(), "it is back");
    }
}
