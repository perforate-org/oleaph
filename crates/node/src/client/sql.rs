//! Answers the clients of `PostgreSQL` from inside a node.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::future::OptionFuture;
use oleaph_client::Client;
use oleaph_net::{Near, Wall};
use oleaph_postgres::{Databases, Guard, Guests};
use oleaph_query::Known;
use oleaph_shard::NamespaceId;
use oleaph_tls::Spoken;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::Certified;
use crate::args::Certificate;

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
        let certified = certificate
            .map(|certificate| Certified::of(certificate, ("PostgreSQL", &[Spoken::Postgres])));
        let certified = certified.transpose()?;
        let tls = certified.as_ref().map(|certified| certified.tls().clone());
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
