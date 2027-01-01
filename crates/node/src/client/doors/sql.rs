//! Answers the clients of `PostgreSQL` from inside a node.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::future::OptionFuture;
use oleaph_client::Client;
use oleaph_consensus::NodeId;
use oleaph_net::{Near, Plane, Quic, Wall};
use oleaph_postgres::{Channels, Databases, Guard, Guests};
use oleaph_query::Known;
use oleaph_shard::SpaceId;
use oleaph_statements::Statements;
use oleaph_tls::Spoken;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::Certified;
use crate::args::Certificate;
use crate::client::{Attending, Hearers, Spread};

/// Answers SQL over the spaces a node's client reaches, as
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
    /// `client`, and encrypts with the `certificate`, if it has one. What they
    /// ask is counted in `statements`. What they tell those who listen goes on
    /// from `me` to the other nodes over QUIC, and what others say there comes
    /// through the hearers.
    ///
    /// # Errors
    ///
    /// When the listener has no address, or the certificate is of no use.
    pub fn start(
        listener: TcpListener,
        (client, statements): (Client<Near, Wall>, Arc<Statements>),
        (guests, certificate): (Guests, Option<Certificate>),
        (me, quic, hearers): (NodeId, Quic, &Hearers),
    ) -> io::Result<Self> {
        let addr = listener.local_addr()?;
        let certified = certificate
            .map(|certificate| Certified::of(certificate, ("PostgreSQL", &[Spoken::Postgres])));
        let certified = certified.transpose()?;
        let tls = certified.as_ref().map(|certified| certified.tls().clone());
        let guard = Guard::new(guests, tls);
        let known = Arc::new(Known::counting(statements));
        let spread = Arc::new(Spread::new(Plane::Postgres, quic));
        let channels = Arc::new(Channels::relaying(Arc::<Spread>::clone(&spread)));
        let hearer = Arc::clone(&hearers.postgres);
        let _first = hearer.channels.set(Arc::clone(&channels));
        let spaces = Arc::new(Spaces {
            client,
            known,
            channels,
            hearer: Arc::clone(&hearer),
        });
        let looks = Arc::clone(&spaces);
        let mut task = JoinSet::new();
        let _handle = task.spawn(async move {
            tokio::select! {
                () = oleaph_postgres::serve(listener, spaces, guard) => {}
                Some(()) = OptionFuture::from(certified.map(Certified::renew)) => {}
                () = crate::client::look(&looks.client, |learned| spread.aim_beside(me, learned.peers())) => {}
                () = hearer.believing(&looks.client) => {}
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

/// The spaces a node's client reaches, each a database.
struct Spaces {
    client: Client<Near, Wall>,
    /// The catalogs its queries have read.
    known: Arc<Known>,
    /// What its clients listen on.
    channels: Arc<Channels>,
    /// Who hears what committees tell.
    hearer: Arc<Attending<Channels>>,
}

impl Databases for Spaces {
    type Shards = Client<Near, Wall>;

    fn shards(&self) -> &Self::Shards {
        &self.client
    }

    fn known(&self) -> &Arc<Known> {
        &self.known
    }

    fn channels(&self) -> &Arc<Channels> {
        &self.channels
    }

    async fn space(&self, name: &str) -> Option<SpaceId> {
        let found = crate::client::named(&self.client, name).await;
        // Whoever comes may listen at once, and hears its committee, which the
        // client may have learned of only now.
        self.hearer.believe(&self.client);
        found
    }
}
