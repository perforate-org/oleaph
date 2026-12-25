//! Answers the clients of `PostgreSQL` from inside a node.

use std::net::SocketAddr;
use std::sync::Arc;

use oleaph_client::Client;
use oleaph_net::{Near, Wall};
use oleaph_postgres::Databases;
use oleaph_query::Known;
use oleaph_shard::NamespaceId;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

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
    /// Starts answering the clients that connect to `listener` through
    /// `client`.
    ///
    /// # Errors
    ///
    /// When the listener has no address.
    pub fn start(listener: TcpListener, client: Client<Near, Wall>) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let known = Arc::new(Known::nothing());
        let namespaces = Arc::new(Namespaces { client, known });
        let looks = Arc::clone(&namespaces);
        let mut task = JoinSet::new();
        let _handle = task.spawn(async move {
            tokio::select! {
                () = oleaph_postgres::serve(listener, namespaces) => {}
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
